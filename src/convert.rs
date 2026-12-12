//! Conversion of an image into the 1- or 2-bit BMP the reader draws (`ImageConverter` of the
//! C++ firmware): rows are read, scaled to fit, toned, dithered and written one at a time.

use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::bmp::{BmpError, BmpReader, row_size, write_header};
use crate::dither::{Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel, rgb_to_gray};
use crate::jpeg::{JpegDecoder, JpegError};
use crate::progressive::{self, ProgressiveError};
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
    /// Decode progressive JPEG too. The C++ firmware has it on the X4 Pro only: its band of
    /// coefficients and tables take some 20 KiB plus 136 bytes per 8 pixels of width.
    pub progressive_jpeg: bool,
}

#[derive(Debug)]
pub enum ConvertError {
    /// The input cannot be read as an image.
    Bmp(BmpError),
    Jpeg(JpegError),
    Progressive(ProgressiveError),
    Png(png::DecodingError),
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
    if usize::from(info.width) * usize::from(info.mcu_height) > MAX_MCU_ROW_BYTES {
        return Err(ConvertError::TooLarge);
    }

    let mut scaler = RowScaler::new(i32::from(info.width), i32::from(info.height), config.max_width, config.max_height)
        .ok_or(ConvertError::TooLarge)?;
    let mut encoder = RowEncoder::new(out, scaler.out_width(), scaler.out_height(), config.one_bit)?;
    decode_jpeg_rows(&mut decoder, should_abort, &mut |row| {
        // After the last output row the scaler takes no more; that is not an error.
        let mut written = Ok(());
        scaler.accumulate(row, &mut |mean| {
            written = encoder.write_row(out, mean);
            written.is_ok()
        });
        written.map_err(ConvertError::from)
    })?;
    // As in C++, a request that came during the last rows still fails the conversion.
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    Ok(())
}

/// Decodes the luma of a baseline JPEG row by row, top first, one row of MCUs at a time (at
/// most 64 KiB), and hands every row of the image width to `row`.
pub fn decode_jpeg_rows<R: Read>(
    decoder: &mut JpegDecoder<R>,
    should_abort: &mut dyn FnMut() -> bool,
    row: &mut dyn FnMut(&[u8]) -> Result<(), ConvertError>,
) -> Result<(), ConvertError> {
    let info = decoder.info();
    let (width, height) = (usize::from(info.width), usize::from(info.height));
    let (mcu_width, mcu_height) = (usize::from(info.mcu_width), usize::from(info.mcu_height));
    if width * mcu_height > MAX_MCU_ROW_BYTES {
        return Err(ConvertError::TooLarge);
    }
    let mut rows = vec![0u8; width * mcu_height];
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
                    // picojpeg keeps the blocks of an MCU at 64 bytes across and 128 down,
                    // whatever the sampling. The C++ converter numbers them row by row instead,
                    // which puts the lower block of a 4:4:0 MCU at 64, an unused block: black
                    // lower halves of every MCU row (fixed here, owner's decision 2026-12-12).
                    let block = (block_y / 8) * 128 + (block_x / 8) * 64;
                    rows[block_y * width + x] = luma[block + (block_y % 8) * 8 + block_x % 8];
                }
            }
            if mcu_x & 3 == 3 && should_abort() {
                return Err(ConvertError::Aborted);
            }
        }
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
/// be set.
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
    // The decoder polls `should_abort` and so does the row handling inside its callback. A
    // request seen in the callback stops the decoder, which then reports `Stopped`; remember it,
    // so that every cancellation ends as `Aborted`.
    let abort = std::cell::RefCell::new(should_abort);
    let requested = std::cell::Cell::new(false);
    let aborted = || {
        let stop = (abort.borrow_mut())();
        requested.set(requested.get() || stop);
        stop
    };
    let info = progressive::probe(&mut input, &mut || aborted()).map_err(progressive_error)?;
    let mut scaler = RowScaler::new(i32::from(info.width), i32::from(info.height), config.max_width, config.max_height)
        .ok_or(ConvertError::TooLarge)?;
    let out_height = scaler.out_height();
    let mut encoder = RowEncoder::new(out, scaler.out_width(), out_height, config.one_bit)?;
    let height = u32::from(info.height);
    let (mut source_rows, mut output_rows) = (0u32, 0usize);
    let mut write_error = None;
    let decoded = progressive::decode(&mut input, &info, &mut || aborted(), &mut |y, gray, width, rows, stride| {
        if u32::from(y) != source_rows
            || width != info.width
            || stride < width
            || source_rows > height
            || u32::from(rows) > height - source_rows
        {
            return false;
        }
        for row in 0..usize::from(rows) {
            if aborted() {
                return false;
            }
            let line = &gray[row * usize::from(stride)..][..usize::from(width)];
            // The scaler can finish before the last source row.
            if output_rows < out_height
                && !scaler.accumulate(line, &mut |mean| {
                    if output_rows >= out_height || aborted() {
                        return false;
                    }
                    if let Err(error) = encoder.write_row(out, mean) {
                        write_error = Some(error);
                        return false;
                    }
                    output_rows += 1;
                    true
                })
            {
                return false;
            }
            source_rows += 1;
        }
        true
    });
    if let Some(error) = write_error {
        return Err(error.into());
    }
    if requested.get() {
        return Err(ConvertError::Aborted);
    }
    match decoded {
        Ok(()) if source_rows == height && output_rows == out_height => Ok(()),
        Ok(()) => Err(ConvertError::Progressive(ProgressiveError::InvalidData)),
        Err(error) => Err(progressive_error(error)),
    }
}

fn progressive_error(error: ProgressiveError) -> ConvertError {
    match error {
        ProgressiveError::Aborted => ConvertError::Aborted,
        error => ConvertError::Progressive(error),
    }
}

/// Largest PNG converted, as in C++.
const MAX_PNG_WIDTH: u32 = 2048;
const MAX_PNG_HEIGHT: u32 = 3072;
/// Chunk data the PNG decoder may keep (EXIF, which it cannot skip). Its rows and inflate
/// buffers (about 170 KiB at most) are not counted.
const MAX_PNG_DECODER_BYTES: usize = 64 * 1024;

/// The palette and transparency a PNG pixel is read with, as pngle reads them.
struct PngPixels<'a> {
    color_type: u8,
    depth: u8,
    channels: usize,
    palette: &'a [u8],
    trns: Option<&'a [u8]>,
}

impl PngPixels<'_> {
    /// Sample `index` of a raw row: depths below 8 are packed from the high bits.
    fn sample(&self, row: &[u8], index: usize) -> u16 {
        match self.depth {
            16 => u16::from_be_bytes([row[index * 2], row[index * 2 + 1]]),
            8 => u16::from(row[index]),
            depth => {
                let bit = index * usize::from(depth);
                let shift = 8 - usize::from(depth) - bit % 8;
                u16::from((row[bit / 8] >> shift) & ((1 << depth) - 1))
            }
        }
    }

    /// The gray of pixel `x`, laid on white by its alpha, as `PngToBmpConverter` computes it from
    /// pngle's RGBA. `None` for a palette index past the palette (pngle's error).
    fn gray(&self, row: &[u8], x: usize) -> Option<u8> {
        let mut v = [0u16; 4];
        for (c, value) in v.iter_mut().enumerate().take(self.channels) {
            *value = self.sample(row, x * self.channels + c);
        }
        let indexed = self.color_type & 1 != 0;
        let max = (1u32 << if indexed { 8 } else { self.depth }) - 1;
        // pngle compares with the 16-bit values of tRNS; the `png` crate keeps only their low
        // bytes below 16 bits per sample, which is all a valid file has there.
        let is_trans = |v: &[u16], n: usize| {
            self.trns.is_some_and(|trns| {
                if self.depth == 16 {
                    trns.len() >= n * 2
                        && (0..n)
                            .all(|i| u32::from(v[i]) == u32::from(trns[i * 2]) * 0x100 + u32::from(trns[i * 2 + 1]))
                } else {
                    trns.len() >= n && (0..n).all(|i| v[i] == u16::from(trns[i]))
                }
            })
        };
        if self.color_type & 2 != 0 {
            if indexed {
                let index = usize::from(v[0]);
                if index >= self.palette.len() / 3 {
                    return None;
                }
                v[0] = u16::from(self.palette[index * 3]);
                v[1] = u16::from(self.palette[index * 3 + 1]);
                v[2] = u16::from(self.palette[index * 3 + 2]);
                v[3] = self.trns.and_then(|trns| trns.get(index)).map_or(max as u16, |&alpha| u16::from(alpha));
            } else if self.color_type & 4 == 0 {
                v[3] = if is_trans(&v, 3) { 0 } else { max as u16 };
            }
        } else {
            v[3] = if self.color_type & 4 != 0 {
                v[1]
            } else if is_trans(&v, 1) {
                0
            } else {
                max as u16
            };
            v[1] = v[0];
            v[2] = v[0];
        }
        let scale = |value: u16| ((u32::from(value) * 255 + max / 2) / max) as u8;
        let gray = u32::from(rgb_to_gray(scale(v[0]), scale(v[1]), scale(v[2])));
        let alpha = u32::from(scale(v[3]));
        Some(((gray * alpha + 255 * (255 - alpha)) / 255) as u8)
    }
}

/// Converts a PNG, as `PngToBmpConverter` does with pngle: every pixel to gray by the lookup
/// tables, laid on white by its alpha, then the same scaling, tone curve and dithering as every
/// image. Rows are decoded one at a time. Interlaced PNG is refused: its rows only complete in
/// the last pass, which would need the whole image in memory (the C++ converter treats each pass
/// as rows and writes garbage).
pub fn convert_png<R: Read + Seek, W: Write>(
    mut input: R,
    out: &mut W,
    config: &ConvertConfig,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let mut head = [0u8; 24];
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    input.read_exact(&mut head)?;
    const SIGNATURE: [u8; 16] =
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
    if head[..16] != SIGNATURE {
        return Err(ConvertError::Unsupported);
    }
    let width = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
    let height = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
    if width == 0 || height == 0 || width > MAX_PNG_WIDTH || height > MAX_PNG_HEIGHT {
        return Err(ConvertError::TooLarge);
    }
    input.seek(SeekFrom::Start(0))?;

    // pngle skips text and colour profiles, so do the same instead of keeping them in memory;
    // the limit bounds what is still kept (EXIF). Checksums are checked as pngle checks them:
    // zlib's Adler-32 and the CRC of every chunk.
    let mut options = png::DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    let mut decoder = png::Decoder::new_with_options(std::io::BufReader::new(input), options);
    decoder.set_limits(png::Limits { bytes: MAX_PNG_DECODER_BYTES });
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().map_err(ConvertError::Png)?;
    let info = reader.info();
    if info.interlaced {
        return Err(ConvertError::Unsupported);
    }
    let palette = info.palette.as_deref().unwrap_or(&[]).to_vec();
    let trns = info.trns.as_deref().map(<[u8]>::to_vec);
    let pixels = PngPixels {
        color_type: info.color_type as u8,
        depth: info.bit_depth as u8,
        channels: info.color_type.samples(),
        palette: &palette,
        trns: trns.as_deref(),
    };

    let mut scaler = RowScaler::new(width as i32, height as i32, config.max_width, config.max_height)
        .ok_or(ConvertError::TooLarge)?;
    let out_height = scaler.out_height();
    let mut encoder = RowEncoder::new(out, scaler.out_width(), out_height, config.one_bit)?;
    let mut gray = vec![0u8; width as usize];
    let mut output_rows = 0usize;
    for _ in 0..height {
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        let row = reader
            .next_row()
            .map_err(ConvertError::Png)?
            .ok_or(ConvertError::Png(png::DecodingError::IoError(io::ErrorKind::UnexpectedEof.into())))?;
        for (x, value) in gray.iter_mut().enumerate() {
            *value = pixels.gray(row.data(), x).ok_or(ConvertError::Unsupported)?;
        }
        let mut written = Ok(());
        scaler.accumulate(&gray, &mut |mean| {
            written = encoder.write_row(out, mean);
            output_rows += 1;
            written.is_ok()
        });
        written?;
    }
    // pngle reads the chunks after the image too; a file that simply ends there is fine.
    match reader.finish() {
        Err(png::DecodingError::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {}
        result => result.map_err(ConvertError::Png)?,
    }
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    if output_rows != out_height {
        return Err(ConvertError::Unsupported);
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
