//! BMP files: reading rows of any BMP the reader supports, and writing the 1- and 2-bit BMPs
//! the converters produce (`Bitmap` and `BitmapHelpers` of the C++ firmware).

use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::convert::{ConvertConfig, ConvertError};
use crate::dither::{AtkinsonDitherer, adjust_pixel, luminance, quantize_simple};
use crate::pipeline::{RowSource, SourceInfo};

/// Largest image [`BmpReader::new`] reads, as in C++; also bounds every row buffer.
pub const MAX_WIDTH: i32 = 2048;
pub const MAX_HEIGHT: i32 = 3072;
/// File header and the `BITMAPINFOHEADER` that follows it.
const HEADER_SIZE: usize = 54;

/// Why a BMP cannot be read; the variants of `BmpReaderError` in C++.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BmpError {
    /// The file could not be read or seeked.
    Io,
    NotBmp,
    DibTooSmall,
    BadPlanes,
    UnsupportedBpp,
    UnsupportedCompression,
    BadDimensions,
    ImageTooLarge,
    PaletteTooLarge,
    /// Offsets or sizes that do not fit the file.
    InvalidData,
    BufferTooSmall,
    ShortReadRow,
}

impl From<io::Error> for BmpError {
    fn from(_: io::Error) -> Self {
        BmpError::Io
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// A BMP read row by row: 1, 2 and 8 bits with a palette, 24 and 32 bits of colour, stored
/// bottom-up or top-down. Only the current row is in memory.
pub struct BmpReader<R> {
    input: R,
    file_size: u64,
    width: i32,
    height: i32,
    top_down: bool,
    bpp: u16,
    row_bytes: usize,
    pixel_offset: u64,
    /// Gray level of every palette index.
    palette: [u8; 256],
    identity_palette: bool,
    ditherer: Option<AtkinsonDitherer>,
    /// The stored row read last, to skip the seek for the next one.
    previous_row: Option<i32>,
}

impl<R: Read + Seek> BmpReader<R> {
    /// Reads the headers and the palette. With `dithering`, [`Self::read_row`] dithers images
    /// of more than two bits per pixel instead of quantizing them. Images over [`MAX_WIDTH`] x
    /// [`MAX_HEIGHT`] are [`BmpError::ImageTooLarge`].
    pub fn new(input: R, dithering: bool) -> Result<Self, BmpError> {
        Self::with_limits(input, dithering, MAX_WIDTH, MAX_HEIGHT)
    }

    /// [`Self::new`] for images of at most `max_width` x `max_height`.
    pub fn with_limits(mut input: R, dithering: bool, max_width: i32, max_height: i32) -> Result<Self, BmpError> {
        let file_size = input.seek(SeekFrom::End(0))?;
        input.seek(SeekFrom::Start(0))?;
        if file_size < HEADER_SIZE as u64 {
            return Err(BmpError::InvalidData);
        }
        let mut header = [0u8; HEADER_SIZE];
        input.read_exact(&mut header)?;

        if u16_at(&header, 0) != 0x4D42 {
            return Err(BmpError::NotBmp);
        }
        let pixel_offset = u64::from(u32_at(&header, 10));
        let info_size = u32_at(&header, 14);
        if info_size < 40 {
            return Err(BmpError::DibTooSmall);
        }
        let width = u32_at(&header, 18) as i32;
        let raw_height = u32_at(&header, 22) as i32;
        if raw_height == i32::MIN {
            return Err(BmpError::BadDimensions);
        }
        let top_down = raw_height < 0;
        let height = raw_height.abs();
        let planes = u16_at(&header, 26);
        let bpp = u16_at(&header, 28);
        let compression = u32_at(&header, 30);
        let colors_used = u32_at(&header, 46);
        if planes != 1 {
            return Err(BmpError::BadPlanes);
        }
        if !matches!(bpp, 1 | 2 | 8 | 24 | 32) {
            return Err(BmpError::UnsupportedBpp);
        }
        // Uncompressed, or bit fields for 32 bits (read as BGRX all the same, as C++ does).
        if !(compression == 0 || (bpp == 32 && compression == 3)) {
            return Err(BmpError::UnsupportedCompression);
        }
        let palette_entries = if colors_used == 0 && bpp <= 8 { 1u32 << bpp } else { colors_used };
        if palette_entries > 256 {
            return Err(BmpError::PaletteTooLarge);
        }
        if width <= 0 || height <= 0 {
            return Err(BmpError::BadDimensions);
        }
        if width > max_width || height > max_height {
            return Err(BmpError::ImageTooLarge);
        }
        let row_bytes = row_size(width as usize, usize::from(bpp));

        let mut palette = [0u8; 256];
        for (index, level) in palette.iter_mut().enumerate() {
            *level = index as u8;
        }
        match bpp {
            1 => palette[..2].copy_from_slice(&[0, 255]),
            2 => palette[..4].copy_from_slice(&[0, 85, 170, 255]),
            _ => {}
        }
        let palette_offset = 14 + u64::from(info_size);
        if palette_offset > pixel_offset || pixel_offset > file_size {
            return Err(BmpError::InvalidData);
        }
        if palette_entries > 0 {
            if u64::from(palette_entries) * 4 > pixel_offset - palette_offset {
                return Err(BmpError::InvalidData);
            }
            input.seek(SeekFrom::Start(palette_offset))?;
            for level in palette.iter_mut().take(palette_entries as usize) {
                let mut bgrx = [0u8; 4];
                input.read_exact(&mut bgrx)?;
                *level = luminance(bgrx[2], bgrx[1], bgrx[0]);
            }
        }
        let identity_palette = bpp == 2 && palette_entries >= 4 && palette[..4] == [0x00, 0x55, 0xAA, 0xFF];
        input.seek(SeekFrom::Start(pixel_offset))?;
        let ditherer = (bpp > 2 && dithering).then(|| AtkinsonDitherer::new(width as usize));

        Ok(Self {
            input,
            file_size,
            width,
            height,
            top_down,
            bpp,
            row_bytes,
            pixel_offset,
            palette,
            identity_palette,
            ditherer,
            previous_row: None,
        })
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn is_top_down(&self) -> bool {
        self.top_down
    }

    pub fn bpp(&self) -> u16 {
        self.bpp
    }

    /// Bytes of one stored row, with its padding to four bytes.
    pub fn row_bytes(&self) -> usize {
        self.row_bytes
    }

    pub fn palette_luminance(&self, index: u8) -> u8 {
        self.palette[usize::from(index)]
    }

    /// A 2-bit image whose palette is black, dark gray, light gray and white: its rows are
    /// already in the panel's levels.
    pub fn is_identity_palette(&self) -> bool {
        self.identity_palette
    }

    /// Whether the file holds every row the headers promise.
    pub fn has_complete_pixel_data(&self) -> bool {
        self.pixel_offset + self.row_bytes as u64 * self.height as u64 <= self.file_size
    }

    /// Reads stored row `storage_row` (0 is the first row in the file) into `buffer`.
    fn load_row(&mut self, buffer: &mut [u8], storage_row: i32) -> Result<(), BmpError> {
        if storage_row < 0 || storage_row >= self.height || buffer.len() < self.row_bytes {
            return Err(BmpError::ShortReadRow);
        }
        if self.previous_row.map(|row| row + 1) != Some(storage_row) {
            let offset = self.pixel_offset + storage_row as u64 * self.row_bytes as u64;
            self.input.seek(SeekFrom::Start(offset)).map_err(|_| BmpError::ShortReadRow)?;
        }
        self.input.read_exact(&mut buffer[..self.row_bytes]).map_err(|_| BmpError::ShortReadRow)?;
        self.previous_row = Some(storage_row);
        Ok(())
    }

    fn storage_row(&self, logical_row: i32) -> i32 {
        if self.top_down { logical_row } else { self.height - 1 - logical_row }
    }

    /// The stored bytes of a row counted from the top of the image.
    pub fn read_raw_row(&mut self, buffer: &mut [u8], logical_row: i32) -> Result<(), BmpError> {
        if buffer.len() < self.row_bytes || logical_row < 0 || logical_row >= self.height {
            return Err(BmpError::BufferTooSmall);
        }
        self.load_row(buffer, self.storage_row(logical_row))
    }

    /// The gray level of every pixel of a row counted from the top. `raw` holds the stored row
    /// on the way, at least [`Self::row_bytes`] long; `gray` takes one byte per pixel.
    pub fn read_gray_row(&mut self, gray: &mut [u8], raw: &mut [u8], logical_row: i32) -> Result<(), BmpError> {
        let width = self.width as usize;
        if gray.len() < width || raw.len() < self.row_bytes || logical_row < 0 || logical_row >= self.height {
            return Err(BmpError::BufferTooSmall);
        }
        self.load_row(raw, self.storage_row(logical_row))?;
        match self.bpp {
            32 => {
                for (pixel, out) in raw.as_chunks::<4>().0.iter().zip(gray.iter_mut()).take(width) {
                    *out = luminance(pixel[2], pixel[1], pixel[0]);
                }
            }
            24 => {
                for (pixel, out) in raw.as_chunks::<3>().0.iter().zip(gray.iter_mut()).take(width) {
                    *out = luminance(pixel[2], pixel[1], pixel[0]);
                }
            }
            8 => {
                for (index, out) in raw.iter().zip(gray.iter_mut()).take(width) {
                    *out = self.palette[usize::from(*index)];
                }
            }
            2 => {
                for (x, out) in gray.iter_mut().enumerate().take(width) {
                    *out = self.palette[usize::from((raw[x >> 2] >> (6 - ((x & 3) << 1))) & 0x03)];
                }
            }
            _ => {
                for (x, out) in gray.iter_mut().enumerate().take(width) {
                    *out = self.palette[usize::from((raw[x >> 3] >> (7 - (x & 7))) & 0x01)];
                }
            }
        }
        Ok(())
    }

    /// A stored row (0 is the first in the file) as panel levels, four pixels a byte, the first
    /// in the high bits: 0 black, 1 dark gray, 2 light gray, 3 white. `out` takes
    /// `(width + 3) / 4` bytes, `raw` [`Self::row_bytes`].
    ///
    /// Colour and 8-bit images go through [`adjust_pixel`] and are dithered or quantized. 2-bit
    /// images keep their levels and 1-bit images become black and white, whatever their palette:
    /// the C++ reader does the same.
    pub fn read_row(&mut self, out: &mut [u8], raw: &mut [u8], storage_row: i32) -> Result<(), BmpError> {
        let width = self.width as usize;
        if out.len() < width.div_ceil(4) {
            return Err(BmpError::BufferTooSmall);
        }
        self.load_row(raw, storage_row)?;
        if self.bpp == 2 && self.identity_palette && self.ditherer.is_none() {
            let bytes = (width * 2).div_ceil(8);
            out[..bytes].copy_from_slice(&raw[..bytes]);
            return Ok(());
        }

        out[..width.div_ceil(4)].fill(0);
        let bpp = self.bpp;
        for x in 0..width {
            let luminance = match bpp {
                32 => luminance(raw[x * 4 + 2], raw[x * 4 + 1], raw[x * 4]),
                24 => luminance(raw[x * 3 + 2], raw[x * 3 + 1], raw[x * 3]),
                8 => self.palette[usize::from(raw[x])],
                2 => self.palette[usize::from((raw[x >> 2] >> (6 - ((x & 3) << 1))) & 0x03)],
                _ => {
                    if raw[x >> 3] & (0x80 >> (x & 7)) != 0 {
                        0xFF
                    } else {
                        0x00
                    }
                }
            };
            let level = match self.ditherer.as_mut() {
                Some(ditherer) => ditherer.process_pixel(adjust_pixel(i32::from(luminance)), x),
                None if bpp > 2 => quantize_simple(adjust_pixel(i32::from(luminance))),
                None => luminance >> 6,
            };
            out[x / 4] |= level << (6 - (x % 4) * 2);
        }
        if let Some(ditherer) = self.ditherer.as_mut() {
            ditherer.next_row();
        }
        Ok(())
    }

    /// Back to the first row, with fresh dithering.
    pub fn rewind(&mut self) -> Result<(), BmpError> {
        self.input.seek(SeekFrom::Start(self.pixel_offset)).map_err(|_| BmpError::Io)?;
        self.previous_row = None;
        if let Some(ditherer) = self.ditherer.as_mut() {
            ditherer.reset();
        }
        Ok(())
    }
}

/// The rows of a BMP as gray ([`BmpReader::read_gray_row`]), top first, for the
/// [`crate::Pipeline`]: one stored row and its gray in memory.
pub struct BmpRows<R> {
    reader: BmpReader<R>,
    raw: Vec<u8>,
    gray: Vec<u8>,
    y: i32,
}

impl<R: Read + Seek> BmpRows<R> {
    /// [`BmpError::ShortReadRow`] for a file that ends before its last row. The rows and the
    /// pipeline of `config` must fit its budget, or [`ConvertError::TooLarge`] before they are
    /// allocated; rows that cannot be allocated are [`ConvertError::OutOfMemory`].
    pub fn new(reader: BmpReader<R>, config: &ConvertConfig) -> Result<Self, ConvertError> {
        if !reader.has_complete_pixel_data() {
            return Err(BmpError::ShortReadRow.into());
        }
        let (width, height) = (reader.width().unsigned_abs(), reader.height().unsigned_abs());
        config.check_budget(width, height, Self::decoder_bytes(&reader))?;
        let zeroed = |len: usize| {
            let mut buffer = Vec::new();
            buffer.try_reserve_exact(len).map_err(|_| ConvertError::OutOfMemory)?;
            buffer.resize(len, 0u8);
            Ok::<_, ConvertError>(buffer)
        };
        Ok(Self { raw: zeroed(reader.row_bytes())?, gray: zeroed(width as usize)?, reader, y: 0 })
    }

    /// The memory of the rows of `reader`: the reader, one stored row and its gray.
    fn decoder_bytes(reader: &BmpReader<R>) -> usize {
        std::mem::size_of::<Self>() + reader.row_bytes() + reader.width().unsigned_abs() as usize
    }
}

impl<R: Read + Seek> RowSource for BmpRows<R> {
    fn info(&self) -> SourceInfo {
        // Both are positive: the reader refuses anything else.
        SourceInfo { width: self.reader.width().unsigned_abs(), height: self.reader.height().unsigned_abs() }
    }

    fn next_row(&mut self, _should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        if self.y >= self.reader.height().abs() {
            return Err(ConvertError::InvalidData);
        }
        self.reader.read_gray_row(&mut self.gray, &mut self.raw, self.y)?;
        self.y += 1;
        Ok(&self.gray)
    }
}

/// Bytes of a row of `width` pixels at `bpp` bits, padded to four bytes; saturates instead of
/// overflowing, so an absurd size fails the limits that follow.
pub fn row_size(width: usize, bpp: usize) -> usize {
    width.saturating_mul(bpp).div_ceil(32).saturating_mul(4)
}

/// Writes the header of a top-down BMP of `width` by `height` at 1 or 2 bits per pixel, with
/// the palette the reader expects: black and white, or black, two grays and white.
pub fn write_header(out: &mut impl Write, width: i32, height: i32, bpp: u16) -> io::Result<()> {
    out.write_all(&header(width, height, bpp)?)
}

/// The bytes of [`write_header`]; not generic, so that every writer shares one copy of it.
fn header(width: i32, height: i32, bpp: u16) -> io::Result<Vec<u8>> {
    if width <= 0 || height <= 0 || !matches!(bpp, 1 | 2) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad BMP size"));
    }
    let colors: u32 = if bpp == 1 { 2 } else { 4 };
    let header_size = 54 + 4 * colors as u64;
    // In u64: on the device `usize` is 32 bits.
    let image_size = (width as u64 * u64::from(bpp)).div_ceil(32) * 4 * height as u64;
    let file_size = header_size + image_size;
    if image_size > u64::from(u32::MAX) || file_size > u64::from(u32::MAX) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "BMP too large"));
    }
    let mut header = Vec::with_capacity(header_size as usize);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&(file_size as u32).to_le_bytes());
    header.extend_from_slice(&[0; 4]);
    header.extend_from_slice(&(header_size as u32).to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(width as u32).to_le_bytes());
    // Negative height: rows top-down.
    header.extend_from_slice(&(height.wrapping_neg() as u32).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&bpp.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(image_size as u32).to_le_bytes());
    // 72 dots per inch.
    header.extend_from_slice(&2835u32.to_le_bytes());
    header.extend_from_slice(&2835u32.to_le_bytes());
    header.extend_from_slice(&colors.to_le_bytes());
    header.extend_from_slice(&colors.to_le_bytes());
    if bpp == 1 {
        header.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00]);
    } else {
        for level in [0x00, 0x55, 0xAA, 0xFF] {
            header.extend_from_slice(&[level, level, level, 0x00]);
        }
    }
    Ok(header)
}
