//! Gray conversion, tone adjustment, quantization and error-diffusion dithering, as the C++
//! firmware does them (`BitmapHelpers`). The constants are tuned to the panel; page and cover
//! output must match the C++ converter byte for byte, so they are copied as they are.

/// Red, green and blue shares of BT.601 gray: `(77 * r + 150 * g + 29 * b) >> 8` split into
/// three tables so that no pixel needs a multiplication. The truncation per channel makes white
/// 253, not 255.
#[rustfmt::skip]
const LUT_R: [u8; 256] = [
      0,   0,   0,   0,   1,   1,   1,   2,   2,   2,   3,   3,   3,   3,   4,   4,
      4,   5,   5,   5,   6,   6,   6,   6,   7,   7,   7,   8,   8,   8,   9,   9,
      9,   9,  10,  10,  10,  11,  11,  11,  12,  12,  12,  12,  13,  13,  13,  14,
     14,  14,  15,  15,  15,  15,  16,  16,  16,  17,  17,  17,  18,  18,  18,  18,
     19,  19,  19,  20,  20,  20,  21,  21,  21,  21,  22,  22,  22,  23,  23,  23,
     24,  24,  24,  24,  25,  25,  25,  26,  26,  26,  27,  27,  27,  27,  28,  28,
     28,  29,  29,  29,  30,  30,  30,  30,  31,  31,  31,  32,  32,  32,  33,  33,
     33,  33,  34,  34,  34,  35,  35,  35,  36,  36,  36,  36,  37,  37,  37,  38,
     38,  38,  39,  39,  39,  39,  40,  40,  40,  41,  41,  41,  42,  42,  42,  42,
     43,  43,  43,  44,  44,  44,  45,  45,  45,  45,  46,  46,  46,  47,  47,  47,
     48,  48,  48,  48,  49,  49,  49,  50,  50,  50,  51,  51,  51,  51,  52,  52,
     52,  53,  53,  53,  54,  54,  54,  54,  55,  55,  55,  56,  56,  56,  57,  57,
     57,  57,  58,  58,  58,  59,  59,  59,  60,  60,  60,  60,  61,  61,  61,  62,
     62,  62,  63,  63,  63,  63,  64,  64,  64,  65,  65,  65,  66,  66,  66,  66,
     67,  67,  67,  68,  68,  68,  69,  69,  69,  69,  70,  70,  70,  71,  71,  71,
     72,  72,  72,  72,  73,  73,  73,  74,  74,  74,  75,  75,  75,  75,  76,  76,
];
#[rustfmt::skip]
const LUT_G: [u8; 256] = [
      0,   0,   1,   1,   2,   2,   3,   4,   4,   5,   5,   6,   7,   7,   8,   8,
      9,  10,  10,  11,  11,  12,  12,  13,  14,  14,  15,  15,  16,  17,  17,  18,
     18,  19,  19,  20,  21,  21,  22,  22,  23,  24,  24,  25,  25,  26,  26,  27,
     28,  28,  29,  29,  30,  31,  31,  32,  32,  33,  33,  34,  35,  35,  36,  36,
     37,  38,  38,  39,  39,  40,  41,  41,  42,  42,  43,  43,  44,  45,  45,  46,
     46,  47,  48,  48,  49,  49,  50,  50,  51,  52,  52,  53,  53,  54,  55,  55,
     56,  56,  57,  57,  58,  59,  59,  60,  60,  61,  62,  62,  63,  63,  64,  64,
     65,  66,  66,  67,  67,  68,  69,  69,  70,  70,  71,  71,  72,  73,  73,  74,
     75,  75,  76,  76,  77,  78,  78,  79,  79,  80,  80,  81,  82,  82,  83,  83,
     84,  85,  85,  86,  86,  87,  87,  88,  89,  89,  90,  90,  91,  92,  92,  93,
     93,  94,  95,  95,  96,  96,  97,  97,  98,  99,  99, 100, 100, 101, 102, 102,
    103, 103, 104, 104, 105, 106, 106, 107, 107, 108, 109, 109, 110, 110, 111, 111,
    112, 113, 113, 114, 114, 115, 116, 116, 117, 117, 118, 118, 119, 120, 120, 121,
    121, 122, 123, 123, 124, 124, 125, 125, 126, 127, 127, 128, 128, 129, 130, 130,
    131, 131, 132, 132, 133, 134, 134, 135, 135, 136, 137, 137, 138, 138, 139, 139,
    140, 141, 141, 142, 142, 143, 144, 144, 145, 145, 146, 146, 147, 148, 148, 149,
];
#[rustfmt::skip]
const LUT_B: [u8; 256] = [
      0,   0,   0,   0,   0,   0,   0,   0,   0,   1,   1,   1,   1,   1,   1,   1,
      1,   1,   2,   2,   2,   2,   2,   2,   2,   2,   2,   3,   3,   3,   3,   3,
      3,   3,   3,   3,   4,   4,   4,   4,   4,   4,   4,   4,   4,   5,   5,   5,
      5,   5,   5,   5,   5,   6,   6,   6,   6,   6,   6,   6,   6,   6,   7,   7,
      7,   7,   7,   7,   7,   7,   7,   8,   8,   8,   8,   8,   8,   8,   8,   8,
      9,   9,   9,   9,   9,   9,   9,   9,  10,  10,  10,  10,  10,  10,  10,  10,
     10,  11,  11,  11,  11,  11,  11,  11,  11,  11,  12,  12,  12,  12,  12,  12,
     12,  12,  12,  13,  13,  13,  13,  13,  13,  13,  13,  14,  14,  14,  14,  14,
     14,  14,  14,  14,  15,  15,  15,  15,  15,  15,  15,  15,  15,  16,  16,  16,
     16,  16,  16,  16,  16,  16,  17,  17,  17,  17,  17,  17,  17,  17,  18,  18,
     18,  18,  18,  18,  18,  18,  18,  19,  19,  19,  19,  19,  19,  19,  19,  19,
     20,  20,  20,  20,  20,  20,  20,  20,  20,  21,  21,  21,  21,  21,  21,  21,
     21,  22,  22,  22,  22,  22,  22,  22,  22,  22,  23,  23,  23,  23,  23,  23,
     23,  23,  23,  24,  24,  24,  24,  24,  24,  24,  24,  24,  25,  25,  25,  25,
     25,  25,  25,  25,  26,  26,  26,  26,  26,  26,  26,  26,  26,  27,  27,  27,
     27,  27,  27,  27,  27,  27,  28,  28,  28,  28,  28,  28,  28,  28,  28,  28,
];

/// Gray level of a colour, by the lookup tables of the C++ converters.
pub fn rgb_to_gray(r: u8, g: u8, b: u8) -> u8 {
    LUT_R[usize::from(r)] + LUT_G[usize::from(g)] + LUT_B[usize::from(b)]
}

/// Gray level of a colour by the formula; the BMP reader uses this one, the tables are for the
/// decoders.
pub fn luminance(r: u8, g: u8, b: u8) -> u8 {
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
