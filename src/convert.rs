//! Conversion of an image into the 1- or 2-bit BMP the reader draws (`ImageConverter` of the
//! C++ firmware): the decoder of the format, as a [`crate::RowSource`], through the
//! [`Pipeline`], which scales, tones, dithers and writes the rows one at a time.

use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::bmp::{BmpError, BmpReader, BmpRows, row_size, write_header};
use crate::budget::MemoryBudget;
use crate::dither::{Atkinson1BitDitherer, AtkinsonDitherer, Dither, FloydSteinbergDitherer, OrderedDitherer, Tone};
use crate::jpeg::{JpegDecoder, JpegError, JpegRows, decode_mcu_row, jpeg_decoder_bytes};
use crate::pipeline::{Pipeline, RowSource, pipeline_bytes};
use crate::png::{PngError, PngRows};
use crate::progressive::{self, ProgressiveDecoder, ProgressiveError, progressive_decoder_bytes, progressive_error};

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
    /// Decode progressive JPEG too. The C++ firmware has it on the X4 Pro only: its band of
    /// coefficients and tables take some 20 KiB plus 136 bytes per 8 pixels of width.
    pub progressive_jpeg: bool,
    /// What the conversion may take; a larger image is [`ConvertError::TooLarge`].
    pub budget: MemoryBudget,
    /// How gray becomes the output levels; Atkinson by default.
    pub dither: Dither,
    /// The tone curve before dithering; contrast 1.35 by default ([`Tone::DEFAULT`]).
    pub tone: Tone,
    /// Average the pixels of a reduction in linear light instead of on their gray values: fine
    /// detail keeps the brightness it has from afar instead of turning darker. Off by default.
    pub linear_light: bool,
}

impl ConvertConfig {
    /// A conversion to fit `max_width` x `max_height` (0: the size of the image), with
    /// progressive JPEG, [`MemoryBudget::DEFAULT`] and the panel's tone and dithering.
    pub const fn new(max_width: i32, max_height: i32, one_bit: bool) -> Self {
        Self {
            max_width,
            max_height,
            one_bit,
            progressive_jpeg: true,
            budget: MemoryBudget::DEFAULT,
            dither: Dither::Atkinson,
            tone: Tone::DEFAULT,
            linear_light: false,
        }
    }

    /// Whether an image of `width` x `height` whose decoder takes `decoder_bytes` fits the
    /// budget together with the pipeline that converts it; [`ConvertError::TooLarge`] if not.
    pub fn check_budget(&self, width: u32, height: u32, decoder_bytes: usize) -> Result<(), ConvertError> {
        let budget = &self.budget;
        if width > budget.max_width || height > budget.max_height {
            return Err(ConvertError::TooLarge);
        }
        if decoder_bytes.saturating_add(pipeline_bytes(width, height, self)) > budget.bytes {
            return Err(ConvertError::TooLarge);
        }
        Ok(())
    }
}

impl Default for ConvertConfig {
    /// The size of the image, four gray levels.
    fn default() -> Self {
        Self::new(0, 0, false)
    }
}

#[derive(Debug)]
pub enum ConvertError {
    /// The input cannot be read as an image.
    Bmp(BmpError),
    Jpeg(JpegError),
    Progressive(ProgressiveError),
    Png(PngError),
    /// A format or an encoding the converter does not handle: interlaced PNG, arithmetic-coded
    /// JPEG, progressive JPEG where it is switched off.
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

/// Writes rows of gray as 1- or 2-bit rows of a BMP, toned and dithered on the way.
pub struct RowEncoder {
    one_bit: bool,
    width: usize,
    row: Vec<u8>,
    tone: [u8; 256],
    ditherer: Ditherer,
    /// The toned row and its levels, for the ditherers that take a whole row.
    toned: Vec<u8>,
    levels: Vec<u8>,
}

/// The ditherer of a [`RowEncoder`]: Atkinson takes a pixel at a time, as it always has; the
/// others a row.
enum Ditherer {
    AtkinsonOneBit(Atkinson1BitDitherer),
    Atkinson(AtkinsonDitherer),
    FloydSteinberg(FloydSteinbergDitherer),
    Ordered(OrderedDitherer),
}

impl RowEncoder {
    /// Writes the BMP header and prepares for `height` rows of `width` pixels, with the panel's
    /// tone curve and Atkinson dithering.
    pub fn new(out: &mut impl Write, width: usize, height: usize, one_bit: bool) -> io::Result<Self> {
        Self::with_options(out, width, height, one_bit, Dither::Atkinson, Tone::DEFAULT)
    }

    /// [`Self::new`] with the given dithering and tone curve.
    pub fn with_options(
        out: &mut impl Write,
        width: usize,
        height: usize,
        one_bit: bool,
        dither: Dither,
        tone: Tone,
    ) -> io::Result<Self> {
        let bpp: u16 = if one_bit { 1 } else { 2 };
        let size = |value: usize| i32::try_from(value).unwrap_or(i32::MAX);
        write_header(out, size(width), size(height), bpp)?;
        let ditherer = match dither {
            Dither::Atkinson if one_bit => Ditherer::AtkinsonOneBit(Atkinson1BitDitherer::new(width)),
            Dither::Atkinson => Ditherer::Atkinson(AtkinsonDitherer::new(width)),
            Dither::FloydSteinberg => Ditherer::FloydSteinberg(FloydSteinbergDitherer::new(width, one_bit)),
            Dither::Ordered => Ditherer::Ordered(OrderedDitherer::new(one_bit)),
        };
        let row_buffers = if dither == Dither::Atkinson { 0 } else { width };
        Ok(Self {
            one_bit,
            width,
            row: vec![0; row_size(width, usize::from(bpp))],
            tone: tone.table(),
            ditherer,
            toned: vec![0; row_buffers],
            levels: vec![0; row_buffers],
        })
    }

    /// Encodes and writes one row of raw gray, `width` bytes.
    pub fn write_row(&mut self, out: &mut impl Write, gray: &[u8]) -> io::Result<()> {
        self.row.fill(0);
        let gray = &gray[..self.width.min(gray.len())];
        let one_bit = self.one_bit;
        let row = &mut self.row;
        let mut put = |x: usize, level: u8| {
            if one_bit {
                row[x >> 3] |= level << (7 - (x & 7));
            } else {
                row[x * 2 / 8] |= level << (6 - (x * 2) % 8);
            }
        };
        match &mut self.ditherer {
            Ditherer::AtkinsonOneBit(ditherer) => {
                for (x, &value) in gray.iter().enumerate() {
                    put(x, ditherer.process_pixel_without_adjustment(i32::from(self.tone[usize::from(value)]), x));
                }
                ditherer.next_row();
            }
            Ditherer::Atkinson(ditherer) => {
                for (x, &value) in gray.iter().enumerate() {
                    put(x, ditherer.process_pixel(i32::from(self.tone[usize::from(value)]), x));
                }
                ditherer.next_row();
            }
            Ditherer::FloydSteinberg(_) | Ditherer::Ordered(_) => {
                let toned = &mut self.toned[..gray.len()];
                for (toned, &value) in toned.iter_mut().zip(gray) {
                    *toned = self.tone[usize::from(value)];
                }
                let levels = &mut self.levels[..gray.len()];
                match &mut self.ditherer {
                    Ditherer::FloydSteinberg(ditherer) => ditherer.process_row(toned, levels),
                    Ditherer::Ordered(ditherer) => ditherer.process_row(toned, levels),
                    _ => {}
                }
                for (x, &level) in levels.iter().enumerate() {
                    put(x, level);
                }
            }
        }
        out.write_all(&self.row)
    }
}

/// Converts a BMP into a top-down 1- or 2-bit BMP that fits the configured size. The working
/// memory is a few rows of the input and output widths, within the budget.
pub fn convert_bmp<R: Read + Seek, W: Write>(
    input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let budget = &config.budget;
    let max = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
    let reader = match BmpReader::with_limits(input, false, max(budget.max_width), max(budget.max_height)) {
        Err(BmpError::ImageTooLarge) => return Err(ConvertError::TooLarge),
        reader => reader?,
    };
    let rows = BmpRows::new(reader)?;
    let info = rows.info();
    config.check_budget(info.width, info.height, rows.decoder_bytes())?;
    Pipeline::new(rows, config)?.run(out, should_abort)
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
/// `JpegToBmpConverter` does: luma only, one row of MCUs at a time (within the budget), then the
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
    let decoder = JpegDecoder::new(input)?;
    let info = decoder.info();
    config.check_budget(u32::from(info.width), u32::from(info.height), jpeg_decoder_bytes(&info))?;
    Pipeline::new(JpegRows::new(decoder), config)?.run(out, should_abort)
}

/// Decodes the luma of a baseline JPEG row by row, top first, one row of MCUs at a time (the
/// width by 8 or 16 bytes), and hands every row of the image width to `row`.
pub fn decode_jpeg_rows<R: Read>(
    decoder: &mut JpegDecoder<R>,
    should_abort: &mut dyn FnMut() -> bool,
    row: &mut dyn FnMut(&[u8]) -> Result<(), ConvertError>,
) -> Result<(), ConvertError> {
    let info = decoder.info();
    let (width, height, mcu_height) = (usize::from(info.width), usize::from(info.height), usize::from(info.mcu_height));
    let mut rows = vec![0u8; width * mcu_height];
    for mcu_y in 0..usize::from(info.mcus_per_col) {
        decode_mcu_row(decoder, &mut rows, should_abort)?;
        for line in rows.chunks_exact(width).take(height.saturating_sub(mcu_y * mcu_height)) {
            row(line)?;
        }
    }
    Ok(())
}

/// Which JPEG decoder a file needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JpegKind {
    Baseline,
    Progressive,
}

/// Walks the markers of a JPEG to its frame marker, as `selectJpegConverter` does: baseline or
/// extended for the baseline decoder, progressive for the progressive one, `None` for every other
/// coding and for damage on the way. The position of `input` is kept.
pub fn select_jpeg<R: Read + Seek>(
    input: &mut R,
    should_abort: &mut dyn FnMut() -> bool,
) -> io::Result<Option<JpegKind>> {
    let entry = input.stream_position()?;
    let size = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(0))?;
    let result = select_jpeg_kind(input, size, should_abort);
    input.seek(SeekFrom::Start(entry))?;
    result
}

fn select_jpeg_kind<R: Read + Seek>(
    input: &mut R,
    size: u64,
    should_abort: &mut dyn FnMut() -> bool,
) -> io::Result<Option<JpegKind>> {
    let read_byte = |input: &mut R| -> io::Result<i32> {
        if input.stream_position()? >= size {
            return Ok(-1);
        }
        let mut byte = [0u8; 1];
        input.read_exact(&mut byte)?;
        Ok(i32::from(byte[0]))
    };
    if read_byte(input)? != 0xFF || read_byte(input)? != 0xD8 {
        return Ok(None);
    }
    loop {
        if should_abort() || read_byte(input)? != 0xFF {
            return Ok(None);
        }
        let mut marker = read_byte(input)?;
        while marker == 0xFF {
            if should_abort() {
                return Ok(None);
            }
            marker = read_byte(input)?;
        }
        if marker <= 0 || matches!(marker, 0xD8 | 0xD9 | 0xDA | 0x01 | 0xD0..=0xD7) {
            return Ok(None);
        }
        let (high, low) = (read_byte(input)?, read_byte(input)?);
        if high < 0 || low < 0 {
            return Ok(None);
        }
        let length = ((high << 8) | low) as u64;
        let position = input.stream_position()?;
        if length < 2 || position > size || length - 2 > size - position {
            return Ok(None);
        }
        match marker {
            0xC0 | 0xC1 => return Ok(Some(JpegKind::Baseline)),
            0xC2 => return Ok(Some(JpegKind::Progressive)),
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCF => return Ok(None),
            _ => {}
        }
        input.seek(SeekFrom::Start(position + length - 2))?;
    }
}

/// Converts a progressive JPEG, as `ProgressiveJpegImageConverter` does: luma decoded band by
/// band, then the same scaling, tone curve and dithering as every image. Both size limits must
/// be set. The band of coefficients must fit the budget; the size of the file does not matter.
pub fn convert_progressive_jpeg<R: Read + Seek, W: Write>(
    mut input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    if config.max_width <= 0 || config.max_height <= 0 {
        return Err(ConvertError::Unsupported);
    }
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    let info = progressive::probe(&mut input, should_abort).map_err(progressive_error)?;
    config.check_budget(u32::from(info.width), u32::from(info.height), progressive_decoder_bytes(&info))?;
    let decoder = ProgressiveDecoder::new(input, &info, should_abort).map_err(progressive_error)?;
    Pipeline::new(decoder, config)?.run(out, should_abort)
}

/// Converts a PNG, as `PngToBmpConverter` does with pngle: the decoder ([`PngRows`], derived
/// from pngle 1.0.2) gives every row as gray by [`crate::luminance`], laid on white by its
/// alpha, and each row takes the same scaling, tone curve and dithering as every image. The
/// file is read 1 KiB at a time as in C++, so damaged files fail where C++ fails. Memory does
/// not depend on the height: about 46 KiB of decoder, two scanlines and the output rows, within
/// the budget.
///
/// Interlaced PNG is refused as unsupported (a deliberate difference): its rows only complete
/// in the last pass, which needs the whole image in memory; C++ takes the pixels of every pass
/// for rows and writes stale row memory.
pub fn convert_png<R: Read, W: Write>(
    input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let rows = PngRows::new(input, config, should_abort)?;
    Pipeline::new(rows, config)?.run(out, should_abort)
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
        Some(ImageFormat::Jpeg) if config.progressive_jpeg => {
            // The marker walk gives up on a request to stop; report that as a cancellation.
            let mut requested = false;
            let kind = select_jpeg(&mut input, &mut || {
                requested = requested || should_abort();
                requested
            })?;
            match kind {
                Some(JpegKind::Baseline) => convert_jpeg(input, out, config, should_abort),
                Some(JpegKind::Progressive) => convert_progressive_jpeg(input, out, config, should_abort),
                None if requested => Err(ConvertError::Aborted),
                None => Err(ConvertError::Unsupported),
            }
        }
        Some(ImageFormat::Jpeg) => convert_jpeg(input, out, config, should_abort),
        Some(ImageFormat::Png) => convert_png(input, out, config, should_abort),
        None => Err(ConvertError::Unsupported),
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use crate::progressive::{ComponentInfo, ProgressiveInfo};

    fn progressive(width: u16, height: u16, h: u8, v: u8) -> ProgressiveInfo {
        let luma = ComponentInfo { id: 1, horizontal: h, vertical: v, quantizer: 0 };
        let chroma = ComponentInfo { id: 2, horizontal: 1, vertical: 1, quantizer: 1 };
        ProgressiveInfo {
            width,
            height,
            component_count: 3,
            max_horizontal: h,
            max_vertical: v,
            components: [luma, chroma, ComponentInfo { id: 3, ..chroma }],
        }
    }

    /// The default budget takes the largest images the converters took before it in the common
    /// formats, at full size: a progressive JPEG of 4:2:0 colour and an RGBA PNG of 16 bits,
    /// 2048 x 3072. Luma sampled 4 x 4, which no common encoder makes, needs more there.
    #[test]
    fn the_default_budget_takes_what_the_converters_took() {
        let config = ConvertConfig::default();
        for (h, v) in [(1, 1), (2, 1), (2, 2)] {
            let info = progressive(2048, 3072, h, v);
            assert!(config.check_budget(2048, 3072, progressive_decoder_bytes(&info)).is_ok(), "{h}x{v}");
        }
        let info = progressive(2048, 3072, 4, 4);
        assert!(config.check_budget(2048, 3072, progressive_decoder_bytes(&info)).is_err(), "4x4");
        let png = std::mem::size_of::<miniz_oxide::inflate::stream::InflateState>() + 1024 + 1280 + 2 * 16384 + 1;
        assert!(config.check_budget(2048, 3072, png).is_ok());
        assert!(matches!(config.check_budget(2049, 16, 0), Err(ConvertError::TooLarge)));
        assert!(matches!(config.check_budget(16, 3073, 0), Err(ConvertError::TooLarge)));
        let full =
            ConvertConfig { budget: MemoryBudget::new(1 << 20, 8192, 8192), ..ConvertConfig::new(480, 800, true) };
        let info = progressive(8192, 8192, 2, 2);
        assert!(full.check_budget(8192, 8192, progressive_decoder_bytes(&info)).is_ok());
    }
}
