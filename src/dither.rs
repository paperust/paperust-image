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

/// The error diffusion or threshold that turns gray into the levels of the output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Dither {
    /// Atkinson error diffusion ([`AtkinsonDitherer`], [`Atkinson1BitDitherer`]): crisp, but a
    /// quarter of the error is dropped, which lightens highlights and darkens shadows. The
    /// default, tuned to the panel.
    #[default]
    Atkinson,
    /// Floyd-Steinberg error diffusion on a serpentine path ([`FloydSteinbergDitherer`]): all of
    /// the error is kept, so the shadows and highlights keep their gray, at the price of more
    /// noise.
    #[cfg(feature = "extra-dither")]
    FloydSteinberg,
    /// An 8 x 8 Bayer threshold matrix ([`OrderedDitherer`]): no error carried from pixel to
    /// pixel, a regular pattern that stays still between neighbouring pictures.
    #[cfg(feature = "extra-dither")]
    Ordered,
}

/// The tone curve applied to every pixel before it is dithered, as a table of 256 entries:
/// gamma, then contrast around the middle gray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tone {
    /// Contrast in percent around gray 128; 135 is the panel's tuning ([`adjust_pixel`]).
    pub contrast: u16,
    /// Gamma in percent: the gray `v` becomes `255 * (v / 255) ^ (100 / gamma)`, so above 100
    /// lightens the middle tones, below 100 darkens them; 100 leaves them.
    #[cfg(feature = "extra-dither")]
    pub gamma: u16,
}

impl Tone {
    /// [`adjust_pixel`]: contrast 1.35, no gamma.
    pub const DEFAULT: Self = Self {
        contrast: CONTRAST_PERCENT as u16,
        #[cfg(feature = "extra-dither")]
        gamma: 100,
    };

    /// The curve as a table: the toned gray of every gray.
    pub fn table(&self) -> [u8; 256] {
        let mut table = [0u8; 256];
        for (gray, entry) in table.iter_mut().enumerate() {
            let curved = self.curve(gray as i32);
            // Clamped to 0..=255 just above.
            *entry = ((curved - 128) * i32::from(self.contrast) / 100 + 128).clamp(0, 255) as u8;
        }
        table
    }
}

impl Tone {
    /// The gamma curve of a gray.
    #[cfg(feature = "extra-dither")]
    fn curve(&self, gray: i32) -> i32 {
        if self.gamma == 100 {
            return gray;
        }
        let exponent = 100.0 / f32::from(self.gamma.max(1));
        (255.0 * (gray as f32 / 255.0).powf(exponent)).round() as i32
    }

    #[cfg(not(feature = "extra-dither"))]
    fn curve(&self, gray: i32) -> i32 {
        gray
    }
}

impl Default for Tone {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(feature = "extra-dither")]
/// The output levels, with the gray each one shows: black and white, or the four levels of the
/// panel at the thresholds of [`AtkinsonDitherer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Levels {
    OneBit,
    Panel,
}

#[cfg(feature = "extra-dither")]
/// The gray of each level of the panel (see [`AtkinsonDitherer::process_pixel`]).
const PANEL_VALUES: [i32; 4] = [15, 30, 80, 210];

#[cfg(feature = "extra-dither")]
impl Levels {
    /// The nearest level of a gray and the gray it shows.
    fn quantize(self, gray: i32) -> (u8, i32) {
        match self {
            Levels::OneBit if gray >= 128 => (1, 255),
            Levels::OneBit => (0, 0),
            Levels::Panel => {
                let level = match gray {
                    ..30 => 0,
                    30..50 => 1,
                    50..140 => 2,
                    _ => 3,
                };
                (level as u8, PANEL_VALUES[level])
            }
        }
    }
}

#[cfg(feature = "extra-dither")]
/// Floyd-Steinberg error diffusion on a serpentine path, to black and white or to the four
/// levels of the panel: the error spreads 7/16 ahead, 3/16, 5/16 and 1/16 to the row below
/// (the last share is the remainder of the rounding), and each row runs the other way from the
/// one before. Error past the ends of a row is dropped.
///
/// ```text
///          X   7/16
///  3/16  5/16  1/16
/// ```
pub struct FloydSteinbergDitherer {
    levels: Levels,
    /// The error of the current row and of the next, with a guard cell on each side.
    rows: [Vec<i16>; 2],
    left_to_right: bool,
}

#[cfg(feature = "extra-dither")]
impl FloydSteinbergDitherer {
    pub fn new(width: usize, one_bit: bool) -> Self {
        Self {
            levels: if one_bit { Levels::OneBit } else { Levels::Panel },
            rows: [vec![0; width + 2], vec![0; width + 2]],
            left_to_right: true,
        }
    }

    /// The levels of a row of toned gray, into `levels` (one per pixel).
    pub fn process_row(&mut self, gray: &[u8], levels: &mut [u8]) {
        let width = gray.len().min(levels.len()).min(self.rows[0].len() - 2);
        let [current, next] = &mut self.rows;
        for i in 0..width {
            let x = if self.left_to_right { i } else { width - 1 - i };
            let cell = x + 1;
            let adjusted = (i32::from(gray[x]) + i32::from(current[cell])).clamp(0, 255);
            let (level, value) = self.levels.quantize(adjusted);
            levels[x] = level;
            let error = adjusted - value;
            let (ahead, behind) = if self.left_to_right { (cell + 1, cell - 1) } else { (cell - 1, cell + 1) };
            // At most 255 * 7 / 16 in size: the cells hold the sum of a few such shares. The last
            // share takes what the rounding of the others left, so no error is lost.
            let (seven, three, five) = (error * 7 / 16, error * 3 / 16, error * 5 / 16);
            current[ahead] = current[ahead].saturating_add(seven as i16);
            next[behind] = next[behind].saturating_add(three as i16);
            next[cell] = next[cell].saturating_add(five as i16);
            next[ahead] = next[ahead].saturating_add((error - seven - three - five) as i16);
        }
        self.rows.swap(0, 1);
        self.rows[1].fill(0);
        self.left_to_right = !self.left_to_right;
    }
}

#[cfg(feature = "extra-dither")]
/// The 8 x 8 Bayer matrix: thresholds 0 to 63 spread as evenly as possible.
#[rustfmt::skip]
const BAYER: [[u8; 8]; 8] = [
    [ 0, 32,  8, 40,  2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44,  4, 36, 14, 46,  6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [ 3, 35, 11, 43,  1, 33,  9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47,  7, 39, 13, 45,  5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

#[cfg(feature = "extra-dither")]
/// Ordered dithering with the 8 x 8 Bayer matrix: each gray falls between two levels and takes
/// the upper one where the matrix is below its place between them. No memory but the row index.
pub struct OrderedDitherer {
    levels: Levels,
    y: usize,
}

#[cfg(feature = "extra-dither")]
impl OrderedDitherer {
    pub fn new(one_bit: bool) -> Self {
        Self { levels: if one_bit { Levels::OneBit } else { Levels::Panel }, y: 0 }
    }

    /// The levels of a row of toned gray, into `levels` (one per pixel).
    pub fn process_row(&mut self, gray: &[u8], levels: &mut [u8]) {
        let matrix = &BAYER[self.y % 8];
        let values: &[i32] = match self.levels {
            Levels::OneBit => &[0, 255],
            Levels::Panel => &PANEL_VALUES,
        };
        for (x, (&gray, level)) in gray.iter().zip(levels.iter_mut()).enumerate() {
            let gray = i32::from(gray);
            // The level below the gray (the first one if it is darker than all).
            let below = values.iter().rposition(|&value| value <= gray).unwrap_or(0);
            *level = if below + 1 >= values.len() {
                below as u8
            } else {
                let (low, high) = (values[below].min(gray), values[below + 1]);
                // Where the gray lies between the two, in 64ths.
                let place = (gray - low) * 64 / (high - low).max(1);
                (below + usize::from(place > i32::from(matrix[x % 8]))) as u8
            };
        }
        self.y += 1;
    }
}
