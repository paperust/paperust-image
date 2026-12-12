//! Conversion of an image into the 1- or 2-bit BMP the reader draws (`ImageConverter` of the
//! C++ firmware): rows are read, scaled to fit, toned, dithered and written one at a time.

use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::bmp::{BmpError, BmpReader, row_size, write_header};
use crate::dither::{Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel};
use crate::jpeg::{JpegDecoder, JpegError};
use crate::scale::RowScaler;

/// Largest JPEG converted, as in C++.
const MAX_JPEG_WIDTH: u16 = 2048;
const MAX_JPEG_HEIGHT: u16 = 3072;
/// Bytes of one row of MCUs of luma; with the width limit it is never reached by a valid file.
const MAX_MCU_ROW_BYTES: usize = 65536;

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
    Jpeg(JpegError),
    /// A format or an encoding the converter does not handle: PNG for now, progressive and
    /// arithmetic-coded JPEG.
    Unsupported,
    /// Larger than the converter accepts.
    TooLarge,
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

impl From<JpegError> for ConvertError {
    fn from(error: JpegError) -> Self {
        ConvertError::Jpeg(error)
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

/// Whether the first frame marker of a JPEG is progressive or arithmetic-coded, which the
/// baseline decoder cannot read. Segments are skipped by their lengths; a damaged file ends the
/// scan with "no". The position of `input` is kept.
pub fn is_progressive_or_arithmetic<R: Read + Seek>(input: &mut R) -> io::Result<bool> {
    let start = input.stream_position()?;
    let size = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(0))?;
    let mut byte = [0u8; 1];
    let mut next = |input: &mut R| -> io::Result<Option<u8>> {
        if input.stream_position()? >= size {
            return Ok(None);
        }
        input.read_exact(&mut byte)?;
        Ok(Some(byte[0]))
    };
    let mut found = false;
    while let Some(c) = next(input)? {
        if c != 0xFF {
            continue;
        }
        let Some(mut marker) = next(input)? else { break };
        while marker == 0xFF {
            match next(input)? {
                Some(c) => marker = c,
                None => break,
            }
        }
        if marker == 0xFF {
            break;
        }
        match marker {
            0xC2 | 0xC9 | 0xCA => {
                found = true;
                break;
            }
            0xC0 | 0xC1 => break,
            // Markers without a length.
            0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7 => {}
            _ => {
                let (Some(high), Some(low)) = (next(input)?, next(input)?) else { break };
                let length = u64::from(u16::from_be_bytes([high, low]));
                let position = input.stream_position()?;
                if length < 2 || length - 2 > size - position {
                    break;
                }
                input.seek(SeekFrom::Start(position + length - 2))?;
            }
        }
    }
    input.seek(SeekFrom::Start(start))?;
    Ok(found)
}

/// Converts a baseline JPEG into a top-down 1- or 2-bit BMP that fits the configured size, as
/// `JpegToBmpConverter` does: luma only, one row of MCUs at a time (at most 64 KiB), then the
/// same scaling, tone curve and dithering as every image.
pub fn convert_jpeg<R: Read + Seek, W: Write>(
    mut input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    if is_progressive_or_arithmetic(&mut input)? {
        return Err(ConvertError::Unsupported);
    }
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    let mut decoder = JpegDecoder::new(input)?;
    let info = decoder.info();
    if info.width > MAX_JPEG_WIDTH || info.height > MAX_JPEG_HEIGHT {
        return Err(ConvertError::TooLarge);
    }
    let (width, height) = (usize::from(info.width), usize::from(info.height));
    let (mcu_width, mcu_height) = (usize::from(info.mcu_width), usize::from(info.mcu_height));
    if width * mcu_height > MAX_MCU_ROW_BYTES {
        return Err(ConvertError::TooLarge);
    }

    let mut scaler = RowScaler::new(i32::from(info.width), i32::from(info.height), config.max_width, config.max_height)
        .ok_or(ConvertError::TooLarge)?;
    let mut encoder = RowEncoder::new(out, scaler.out_width(), scaler.out_height(), config.one_bit)?;
    let mut rows = vec![0u8; width * mcu_height];
    let blocks_per_row = mcu_width / 8;
    let mut written = Ok(());
    for mcu_y in 0..usize::from(info.mcus_per_col) {
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        rows.fill(0);
        for mcu_x in 0..usize::from(info.mcus_per_row) {
            decoder.decode_mcu()?;
            let luma = decoder.mcu_luma();
            for block_y in 0..mcu_height {
                for block_x in 0..mcu_width {
                    let x = mcu_x * mcu_width + block_x;
                    if x >= width {
                        continue;
                    }
                    // C++ numbers blocks row by row, but picojpeg stores the lower block of a
                    // 4:4:0 MCU at 128, not 64: those images get black lower halves of MCUs in
                    // C++, and here too until the owner decides otherwise.
                    let block = (block_y / 8) * blocks_per_row + block_x / 8;
                    rows[block_y * width + x] = luma[block * 64 + (block_y % 8) * 8 + block_x % 8];
                }
            }
            if mcu_x & 3 == 3 && should_abort() {
                return Err(ConvertError::Aborted);
            }
        }
        for row in rows.chunks_exact(width).take(height.saturating_sub(mcu_y * mcu_height)) {
            // After the last output row the scaler takes no more; that is not an error.
            scaler.accumulate(row, &mut |mean| {
                written = encoder.write_row(out, mean);
                written.is_ok()
            });
            std::mem::replace(&mut written, Ok(()))?;
        }
    }
    // As in C++, a request that came during the last rows still fails the conversion.
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    Ok(())
}

/// Converts an image of any supported format, recognised by its first bytes, into the BMP the
/// reader draws.
pub fn convert_image<R: Read + Seek, W: Write>(
    mut input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let mut head = [0u8; 8];
    let count = input.read(&mut head)?;
    input.seek(SeekFrom::Start(0))?;
    match detect_format(&head[..count]) {
        Some(ImageFormat::Bmp) => convert_bmp(input, out, config, should_abort),
        Some(ImageFormat::Jpeg) => convert_jpeg(input, out, config, should_abort),
        Some(ImageFormat::Png) | None => Err(ConvertError::Unsupported),
    }
}
