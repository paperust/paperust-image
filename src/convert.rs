//! Conversion of an image into the 1- or 2-bit BMP the reader draws (`ImageConverter` of the
//! C++ firmware): rows are read, scaled to fit, toned, dithered and written one at a time.

use std::io::{self, Read, Seek, Write};

use crate::bmp::{BmpError, BmpReader, row_size, write_header};
use crate::dither::{Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel};
use crate::scale::RowScaler;

/// The kind of an image file, by its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Bmp,
}

/// Recognises JPEG, PNG and BMP by their signatures.
pub fn detect_format(head: &[u8]) -> Option<ImageFormat> {
    if head.starts_with(&[0xFF, 0xD8]) {
        Some(ImageFormat::Jpeg)
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageFormat::Png)
    } else if head.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else {
        None
    }
}

/// What the output should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertConfig {
    /// The image is scaled down to fit; 0 in either keeps the size.
    pub max_width: i32,
    pub max_height: i32,
    /// Black and white instead of four levels.
    pub one_bit: bool,
}

#[derive(Debug)]
pub enum ConvertError {
    /// The input cannot be read as an image.
    Bmp(BmpError),
    /// Writing the output failed.
    Io(io::Error),
    /// `should_abort` asked to stop.
    Aborted,
}

impl From<BmpError> for ConvertError {
    fn from(error: BmpError) -> Self {
        ConvertError::Bmp(error)
    }
}

impl From<io::Error> for ConvertError {
    fn from(error: io::Error) -> Self {
        ConvertError::Io(error)
    }
}

/// Writes rows of gray as 1- or 2-bit rows of a BMP, dithering them on the way.
pub struct RowEncoder {
    one_bit: bool,
    width: usize,
    row: Vec<u8>,
    one_bit_ditherer: Atkinson1BitDitherer,
    ditherer: AtkinsonDitherer,
}

impl RowEncoder {
    /// Writes the BMP header and prepares for `height` rows of `width` pixels.
    pub fn new(out: &mut impl Write, width: usize, height: usize, one_bit: bool) -> io::Result<Self> {
        let bpp: u16 = if one_bit { 1 } else { 2 };
        let size = |value: usize| i32::try_from(value).unwrap_or(i32::MAX);
        write_header(out, size(width), size(height), bpp)?;
        Ok(Self {
            one_bit,
            width,
            row: vec![0; row_size(width, usize::from(bpp))],
            // Only one of the two is used; each holds three rows of the output width.
            one_bit_ditherer: Atkinson1BitDitherer::new(if one_bit { width } else { 0 }),
            ditherer: AtkinsonDitherer::new(if one_bit { 0 } else { width }),
        })
    }

    /// Encodes and writes one row of raw gray, `width` bytes.
    pub fn write_row(&mut self, out: &mut impl Write, gray: &[u8]) -> io::Result<()> {
        self.row.fill(0);
        for (x, &value) in gray.iter().enumerate().take(self.width) {
            if self.one_bit {
                let bit = self.one_bit_ditherer.process_pixel(i32::from(value), x);
                self.row[x >> 3] |= bit << (7 - (x & 7));
            } else {
                let level = self.ditherer.process_pixel(adjust_pixel(i32::from(value)), x);
                self.row[x * 2 / 8] |= level << (6 - (x * 2) % 8);
            }
        }
        if self.one_bit {
            self.one_bit_ditherer.next_row();
        } else {
            self.ditherer.next_row();
        }
        out.write_all(&self.row)
    }
}

/// Converts a BMP into a top-down 1- or 2-bit BMP that fits the configured size. The working
/// memory is a few rows of the input and output widths.
pub fn convert_bmp<R: Read + Seek, W: Write>(
    input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let mut bitmap = BmpReader::new(input, false)?;
    if !bitmap.has_complete_pixel_data() {
        return Err(BmpError::ShortReadRow.into());
    }
    let mut scaler = RowScaler::new(bitmap.width(), bitmap.height(), config.max_width, config.max_height)
        .ok_or(BmpError::BadDimensions)?;
    let mut encoder = RowEncoder::new(out, scaler.out_width(), scaler.out_height(), config.one_bit)?;
    let mut gray = vec![0u8; bitmap.width() as usize];
    let mut raw = vec![0u8; bitmap.row_bytes()];
    let mut written = Ok(());
    for y in 0..bitmap.height() {
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        bitmap.read_gray_row(&mut gray, &mut raw, y)?;
        let accepted = scaler.accumulate(&gray, &mut |mean| {
            written = encoder.write_row(out, mean);
            written.is_ok()
        });
        std::mem::replace(&mut written, Ok(()))?;
        if !accepted {
            return Err(io::Error::other("the scaler took no more rows").into());
        }
    }
    Ok(())
}
