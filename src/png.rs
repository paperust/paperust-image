//! Streaming PNG decoding into rows of gray, derived from pngle 1.0.2 (kikuchan, MIT), the
//! decoder of the C++ firmware: the same chunk rules, checks and errors, but whole scanlines
//! instead of a call per pixel. The file is read through a 1 KiB buffer, as `PngToBmpConverter`
//! read it, so damaged files fail where they failed there. Memory does not depend on the image
//! height: the inflater of `miniz_oxide` (its 32 KiB dictionary and tables, about 43 KiB), one
//! scanline unfiltered in place, a row of gray, the read buffer, the palette and tRNS.
//!
//! As in the firmware, no display gamma is set, so gAMA is read and has no effect. Interlaced
//! PNG is refused: its rows only complete in the last pass, which needs the whole image.

use std::io::{self, Read};

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::convert::{ConvertConfig, ConvertError};
use crate::dither::luminance;
use crate::pipeline::{RowSource, SourceInfo};

/// Why pngle stopped (its `pngle_error` strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngError {
    /// "Incorrect PNG signature"
    Signature,
    /// "Invalid IHDR chunk size"
    IhdrSize,
    /// "Multiple IHDR chunks are not allowed"
    MultipleIhdr,
    /// "Invalid IDAT chunk size"
    IdatSize,
    /// "No IHDR chunk is found"
    NoIhdr,
    /// "No PLTE chunk is found"
    NoPlte,
    /// "Invalid PLTE chunk size"
    PlteSize,
    /// "Too many PLTE chunk"
    MultiplePlte,
    /// "PLTE chunk is prohibited on the color type"
    PlteProhibited,
    /// "Too many palettes in PLTE"
    PlteTooLong,
    /// "No IDAT chunk is found"
    NoIdat,
    /// "Invalid IEND chunk size"
    IendSize,
    /// "Invalid tRNS chunk size"
    TrnsSize,
    /// "Too many tRNS chunk"
    MultipleTrns,
    /// "Too many palettes in tRNS"
    TrnsTooLong,
    /// "tRNS chunk is prohibited on the color type"
    TrnsProhibited,
    /// "Invalid bit depth"
    BitDepth,
    /// "Incorrect IHDR info"
    ColorType,
    /// "Unsupported compression type in IHDR"
    Compression,
    /// "Unsupported filter type in IHDR"
    FilterMethod,
    /// "Invalid filter type is found"
    FilterType,
    /// "Color index is out of range"
    ColorIndex,
    /// "Failed to decompress the IDAT stream"
    Inflate,
    /// "Chunk data has been consumed too much"
    Overconsumed,
    /// "CRC mismatch"
    Crc,
    /// "Insufficient memory": the scanline buffers could not be allocated.
    OutOfMemory,
    /// Not pngle's: the converter's read buffer filled up with bytes the decoder would not take
    /// (`PngToBmpConverter` gives up then), or the file ended before the last row.
    Incomplete,
}

/// IHDR as pngle keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PngHeader {
    width: u32,
    height: u32,
    depth: u8,
    color_type: u8,
    compression: u8,
    filter: u8,
    interlace: u8,
}

/// The read buffer of `PngToBmpConverter`: a file whose bytes the decoder stops taking fails
/// once this much is waiting.
const PNG_READ_BUFFER: usize = 1024;

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

const CHUNK_IHDR: u32 = u32::from_be_bytes(*b"IHDR");
const CHUNK_PLTE: u32 = u32::from_be_bytes(*b"PLTE");
const CHUNK_IDAT: u32 = u32::from_be_bytes(*b"IDAT");
const CHUNK_IEND: u32 = u32::from_be_bytes(*b"IEND");
const CHUNK_TRNS: u32 = u32::from_be_bytes(*b"tRNS");
const CHUNK_GAMA: u32 = u32::from_be_bytes(*b"gAMA");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Signature,
    ChunkHeader,
    ChunkData,
    Crc,
    /// After the CRC of IEND: the rest of the file is ignored.
    End,
}

/// What the decoder reads up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goal {
    /// The first byte of image data, with the header and the palette before it.
    ImageData,
    /// The end of the scanline being filled.
    Row,
    /// The end of the file, past the last row.
    End,
}

/// Why the decoder stopped reading.
enum Stop {
    Reached,
    /// The input ended, or the decoder takes none of the bytes left and fewer than
    /// [`PNG_READ_BUFFER`] of them are left (`PngToBmpConverter` saw the end of the file then).
    InputEnded,
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a16, b16, c16) = (i16::from(a), i16::from(b), i16::from(c));
    let p = a16 + b16 - c16;
    let (pa, pb, pc) = ((p - a16).abs(), (p - b16).abs(), (p - c16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Gray laid on white by `alpha`, both 8 bits.
fn on_white(gray: u8, alpha: u8) -> u8 {
    let (gray, alpha) = (u32::from(gray), u32::from(alpha));
    // At most 255 * 255 / 255.
    ((gray * alpha + 255 * (255 - alpha)) / 255) as u8
}

/// A PNG decoded row by row into gray ([`luminance`], laid on white by the alpha), for the
/// [`crate::Pipeline`].
pub struct PngRows<R> {
    config: ConvertConfig,
    input: R,
    /// In place, as the converter kept it on the stack.
    buffer: [u8; PNG_READ_BUFFER],
    /// The bytes of `buffer` not taken yet.
    start: usize,
    end: usize,
    input_ended: bool,
    state: State,
    hdr: PngHeader,
    /// 0 until IHDR is read.
    channels: u32,
    palette: Option<Vec<u8>>,
    n_palettes: usize,
    trans_palette: Option<Vec<u8>>,
    n_trans_palettes: usize,
    /// The gray of every palette index, made again when the palette or tRNS changes.
    palette_gray: Vec<u8>,
    palette_gray_valid: bool,
    chunk_type: u32,
    chunk_remain: u32,
    crc32: u32,
    idat_seen: bool,
    /// Made once IHDR is within the budget.
    inflater: Option<Box<InflateState>>,
    /// The end of the zlib stream was reached: IDAT bytes after it are not taken, as pngle took
    /// none once its inflater was done.
    inflate_done: bool,
    /// The inflater filled the buffer it was given and may hold more inflated bytes.
    inflate_pending: bool,
    /// The scanline, unfiltered in place as its bytes come: the first `filled` bytes belong to
    /// the row being read, the rest still to the row above (zeros above the first).
    line: Vec<u8>,
    filled: usize,
    /// The filter byte of the row being read, once it came.
    filter: Option<u8>,
    /// The bytes of the row above that a Paeth row has overwritten, the last `bytes_per_pixel`
    /// of them: its upper left.
    upper_left: [u8; 8],
    /// The row of gray lent to the pipeline; until the row is whole, the inflated bytes before
    /// they are unfiltered into `line`.
    gray: Vec<u8>,
    rows_done: u32,
}

impl<R: Read> PngRows<R> {
    /// Reads the file up to its first image data: the signature, IHDR, the palette and tRNS.
    /// [`ConvertError::TooLarge`] for an image over the budget of `config`: its size is read from
    /// the first 24 bytes before anything else, its memory from IHDR.
    /// [`ConvertError::Unsupported`] for another file or an interlaced PNG.
    pub fn new(
        mut input: R,
        config: &ConvertConfig,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<Self, ConvertError> {
        let mut buffer = [0u8; PNG_READ_BUFFER];
        let mut buffered = 0;
        while buffered < 24 {
            if should_abort() {
                return Err(ConvertError::Aborted);
            }
            let count = read_full(&mut input, &mut buffer[buffered..24])?;
            if count == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            buffered += count;
        }
        const HEAD: [u8; 16] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        if buffer[..16] != HEAD {
            return Err(ConvertError::Unsupported);
        }
        let width = u32::from_be_bytes([buffer[16], buffer[17], buffer[18], buffer[19]]);
        let height = u32::from_be_bytes([buffer[20], buffer[21], buffer[22], buffer[23]]);
        if width == 0 || height == 0 || width > config.budget.max_width || height > config.budget.max_height {
            return Err(ConvertError::TooLarge);
        }
        let mut rows = Self {
            config: *config,
            input,
            buffer,
            start: 0,
            end: buffered,
            input_ended: false,
            state: State::Signature,
            hdr: PngHeader::default(),
            channels: 0,
            palette: None,
            n_palettes: 0,
            trans_palette: None,
            n_trans_palettes: 0,
            palette_gray: Vec::new(),
            palette_gray_valid: false,
            chunk_type: 0,
            chunk_remain: 0,
            crc32: 0,
            idat_seen: false,
            inflater: None,
            inflate_done: false,
            inflate_pending: false,
            line: Vec::new(),
            filled: 0,
            filter: None,
            upper_left: [0; 8],
            gray: Vec::new(),
            rows_done: 0,
        };
        match rows.read_to(Goal::ImageData, should_abort)? {
            Stop::Reached => Ok(rows),
            Stop::InputEnded => Err(ConvertError::Png(PngError::Incomplete)),
        }
    }

    /// Takes buffered bytes and reads more until `goal`, as `PngToBmpConverter` fed pngle: a
    /// decoder that takes none of a full buffer has failed.
    fn read_to(&mut self, goal: Goal, should_abort: &mut dyn FnMut() -> bool) -> Result<Stop, ConvertError> {
        loop {
            let reached = match goal {
                Goal::ImageData => self.state == State::ChunkData && self.chunk_type == CHUNK_IDAT,
                Goal::Row => self.filter.is_some() && self.filled == self.line.len(),
                Goal::End => self.state == State::End,
            };
            if reached {
                return Ok(Stop::Reached);
            }
            // Bytes inflated before and waiting in the inflater come first, whatever chunk the
            // file is at.
            if self.inflate_pending && goal != Goal::ImageData {
                self.inflate(0, goal)?;
                continue;
            }
            if self.start < self.end && self.step(goal)? {
                continue;
            }
            if self.input_ended {
                return Ok(Stop::InputEnded);
            }
            if self.end - self.start == self.buffer.len() {
                return Err(ConvertError::Png(PngError::Incomplete));
            }
            if should_abort() {
                return Err(ConvertError::Aborted);
            }
            self.buffer.copy_within(self.start..self.end, 0);
            (self.start, self.end) = (0, self.end - self.start);
            let count = read_full(&mut self.input, &mut self.buffer[self.end..])?;
            self.end += count;
            self.input_ended = count == 0;
        }
    }

    /// One step of pngle's `pngle_feed` on the buffered bytes: whether it took any or changed
    /// state.
    fn step(&mut self, goal: Goal) -> Result<bool, ConvertError> {
        let state = self.state;
        let buf = &self.buffer[self.start..self.end];
        let taken = match self.state {
            State::End => buf.len(),
            State::Signature => {
                if buf.len() < SIGNATURE.len() {
                    return Ok(false);
                }
                if buf[..8] != SIGNATURE {
                    return Err(ConvertError::Png(PngError::Signature));
                }
                self.state = State::ChunkHeader;
                SIGNATURE.len()
            }
            State::ChunkHeader => {
                if buf.len() < 8 {
                    return Ok(false);
                }
                self.chunk_remain = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
                self.chunk_type = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                self.crc32 = crc32(0, &buf[4..8]);
                self.state = State::ChunkData;
                self.check_chunk_header().map_err(ConvertError::Png)?;
                8
            }
            State::ChunkData => {
                let len = (self.end - self.start).min(self.chunk_remain as usize);
                let (consumed, produced) = self.handle_chunk(len, goal)?;
                if consumed > 0 {
                    // Never more than `len`, which the chunk's length bounds.
                    self.chunk_remain -= consumed as u32;
                    self.crc32 = crc32(self.crc32, &self.buffer[self.start..self.start + consumed]);
                }
                if self.chunk_remain == 0 {
                    self.state = State::Crc;
                }
                if produced && consumed == 0 {
                    return Ok(true);
                }
                consumed
            }
            State::Crc => {
                if buf.len() < 4 {
                    return Ok(false);
                }
                if u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) != self.crc32 {
                    return Err(ConvertError::Png(PngError::Crc));
                }
                self.state = if self.chunk_type == CHUNK_IEND { State::End } else { State::ChunkHeader };
                4
            }
        };
        self.start += taken;
        Ok(taken > 0 || self.state != state)
    }

    /// The sanity checks and set-up of `PNGLE_STATE_FIND_CHUNK_HEADER`.
    fn check_chunk_header(&mut self) -> Result<(), PngError> {
        let remain = self.chunk_remain;
        let depth_entries = 1u64.checked_shl(u32::from(self.hdr.depth)).unwrap_or(u64::MAX);
        let error = match self.chunk_type {
            CHUNK_IHDR if remain != 13 => Some(PngError::IhdrSize),
            CHUNK_IHDR if self.channels != 0 => Some(PngError::MultipleIhdr),
            CHUNK_IDAT if remain == 0 => Some(PngError::IdatSize),
            CHUNK_IDAT if self.channels == 0 => Some(PngError::NoIhdr),
            CHUNK_IDAT if self.hdr.color_type == 3 && self.palette.is_none() => Some(PngError::NoPlte),
            CHUNK_IDAT => {
                self.idat_seen = true;
                None
            }
            CHUNK_PLTE if remain == 0 => Some(PngError::PlteSize),
            CHUNK_PLTE if self.channels == 0 => Some(PngError::NoIhdr),
            CHUNK_PLTE if self.palette.is_some() => Some(PngError::MultiplePlte),
            CHUNK_PLTE if !matches!(self.hdr.color_type, 2 | 3 | 6) => Some(PngError::PlteProhibited),
            CHUNK_PLTE if !remain.is_multiple_of(3) => Some(PngError::PlteSize),
            CHUNK_PLTE if u64::from(remain / 3) > depth_entries.min(256) => Some(PngError::PlteTooLong),
            CHUNK_PLTE => {
                self.palette = Some(vec![0; (remain / 3 * 3) as usize]);
                self.n_palettes = 0;
                None
            }
            CHUNK_IEND if !self.idat_seen => Some(PngError::NoIdat),
            CHUNK_IEND if remain > 0 => Some(PngError::IendSize),
            CHUNK_TRNS if remain == 0 => Some(PngError::TrnsSize),
            CHUNK_TRNS if self.channels == 0 => Some(PngError::NoIhdr),
            CHUNK_TRNS if self.trans_palette.is_some() => Some(PngError::MultipleTrns),
            CHUNK_TRNS => match self.hdr.color_type {
                3 if u64::from(remain) > depth_entries => Some(PngError::TrnsTooLong),
                0 if remain != 2 => Some(PngError::TrnsSize),
                2 if remain != 6 => Some(PngError::TrnsSize),
                0 | 2 | 3 => {
                    // At most 256 bytes: checked just above.
                    self.trans_palette = Some(vec![0; remain as usize]);
                    self.n_trans_palettes = 0;
                    None
                }
                _ => Some(PngError::TrnsProhibited),
            },
            _ => None,
        };
        error.map_or(Ok(()), Err)
    }

    /// `pngle_handle_chunk` on the first `len` buffered bytes, all of the current chunk: how many
    /// it took (0: it wants more at once) and whether it inflated any bytes.
    fn handle_chunk(&mut self, len: usize, goal: Goal) -> Result<(usize, bool), ConvertError> {
        let buf = &self.buffer[self.start..self.start + len];
        let png = |error| Err(ConvertError::Png(error));
        let taken = match self.chunk_type {
            CHUNK_IHDR => {
                if buf.len() < 13 {
                    return Ok((0, false));
                }
                self.hdr = PngHeader {
                    width: u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]),
                    height: u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
                    depth: buf[8],
                    color_type: buf[9],
                    compression: buf[10],
                    filter: buf[11],
                    interlace: buf[12],
                };
                self.start_image()?;
                13
            }
            CHUNK_IDAT => return self.inflate(len, goal),
            CHUNK_PLTE => {
                if buf.len() < 3 {
                    return Ok((0, false));
                }
                let at = self.n_palettes * 3;
                let entry = self.palette.as_mut().and_then(|palette| palette.get_mut(at..at + 3));
                // The chunk length was checked against the palette's size.
                let Some(entry) = entry else { return png(PngError::Overconsumed) };
                entry.copy_from_slice(&buf[..3]);
                self.n_palettes += 1;
                self.palette_gray_valid = false;
                3
            }
            CHUNK_IEND => 0,
            CHUNK_TRNS => {
                let consume = match self.hdr.color_type {
                    3 => 1,
                    0 => 2,
                    2 => 6,
                    _ => return png(PngError::TrnsProhibited),
                };
                if buf.len() < consume {
                    return Ok((0, false));
                }
                let at = self.n_trans_palettes;
                let entry = self.trans_palette.as_mut().and_then(|trans| trans.get_mut(at..at + consume));
                let Some(entry) = entry else { return png(PngError::Overconsumed) };
                entry.copy_from_slice(&buf[..consume]);
                self.n_trans_palettes += 1;
                self.palette_gray_valid = false;
                consume
            }
            // Gamma correction is off without a display gamma, which the firmware never sets.
            CHUNK_GAMA => {
                if buf.len() < 4 {
                    0
                } else {
                    4
                }
            }
            _ => buf.len(),
        };
        Ok((taken, false))
    }

    /// The checks of IHDR and the scanline buffers.
    fn start_image(&mut self) -> Result<(), ConvertError> {
        let depth = self.hdr.depth;
        let (channels, depth_ok) = match self.hdr.color_type {
            0 => (1, matches!(depth, 1 | 2 | 4 | 8 | 16)),
            2 => (3, matches!(depth, 8 | 16)),
            3 => (1, matches!(depth, 1 | 2 | 4 | 8)),
            4 => (2, matches!(depth, 8 | 16)),
            6 => (4, matches!(depth, 8 | 16)),
            _ => return Err(ConvertError::Png(PngError::ColorType)),
        };
        self.channels = channels;
        let error = if !depth_ok {
            Some(PngError::BitDepth)
        } else if self.hdr.compression != 0 {
            Some(PngError::Compression)
        } else if self.hdr.filter != 0 {
            Some(PngError::FilterMethod)
        } else {
            None
        };
        if let Some(error) = error {
            return Err(ConvertError::Png(error));
        }
        let stride = usize::try_from(self.stride()).map_err(|_| ConvertError::TooLarge)?;
        // The inflater, the read buffer, the palette, its grays and tRNS, the scanline and the row
        // of gray.
        let fixed = std::mem::size_of::<InflateState>() + PNG_READ_BUFFER + 768 + 256 + 256;
        let rows = stride.saturating_add(self.hdr.width as usize);
        self.config.check_budget(self.hdr.width, self.hdr.height, fixed.saturating_add(rows))?;
        if self.hdr.interlace != 0 {
            return Err(ConvertError::Unsupported);
        }
        let (mut line, mut gray) = (Vec::new(), Vec::new());
        if line.try_reserve_exact(stride).is_err() || gray.try_reserve_exact(self.hdr.width as usize).is_err() {
            return Err(ConvertError::Png(PngError::OutOfMemory));
        }
        line.resize(stride, 0);
        gray.resize(self.hdr.width as usize, 0);
        self.inflater = Some(InflateState::new_boxed(DataFormat::Zlib));
        (self.line, self.gray, self.filled, self.filter) = (line, gray, 0, None);
        Ok(())
    }

    /// Bytes of a scanline without its filter byte.
    fn stride(&self) -> u64 {
        (u64::from(self.hdr.width) * u64::from(self.channels) * u64::from(self.hdr.depth)).div_ceil(8)
    }

    fn bytes_per_pixel(&self) -> usize {
        ((self.channels * u32::from(self.hdr.depth)).div_ceil(8)) as usize
    }

    /// Inflates the first `len` buffered bytes of IDAT (none: only what the inflater holds): at
    /// most up to the end of the scanline being read, which takes them unfiltered, or past the
    /// last row only to check the rest of the stream; through the row of gray, free until the
    /// row is whole.
    fn inflate(&mut self, len: usize, goal: Goal) -> Result<(usize, bool), ConvertError> {
        if self.inflate_done || goal == Goal::ImageData {
            return Ok((0, false));
        }
        let past_last_row = self.rows_done >= self.hdr.height;
        let wanted = if past_last_row {
            self.gray.len()
        } else {
            usize::from(self.filter.is_none()) + self.line.len() - self.filled
        };
        let room = wanted.min(self.gray.len());
        let output = &mut self.gray[..room];
        if output.is_empty() {
            return Ok((0, false));
        }
        let input = &self.buffer[self.start..self.start + len];
        // pngle refuses IDAT before IHDR, which makes the inflater.
        let Some(inflater) = self.inflater.as_mut() else { return Err(ConvertError::Png(PngError::NoIhdr)) };
        let result = inflate(inflater, input, output, MZFlush::None);
        match result.status {
            Ok(MZStatus::StreamEnd) => self.inflate_done = true,
            // No progress without more input.
            Ok(_) | Err(MZError::Buf) => {}
            Err(_) => return Err(ConvertError::Png(PngError::Inflate)),
        }
        let written = result.bytes_written;
        self.inflate_pending = !self.inflate_done && written == output.len();
        if !past_last_row {
            let mut bytes = &self.gray[..written];
            if self.filter.is_none()
                && let Some((&filter, rest)) = bytes.split_first()
            {
                self.filter = Some(filter);
                bytes = rest;
            }
            let filter = self.filter.unwrap_or(0);
            let bpp = self.bytes_per_pixel();
            unfilter(&mut self.line, self.filled, filter, bpp, &mut self.upper_left, bytes);
            self.filled += bytes.len();
        }
        Ok((result.bytes_consumed, written > 0))
    }

    /// The gray of every palette index: its colour by [`luminance`], laid on white by tRNS.
    fn palette_gray(&mut self) -> &[u8] {
        if !self.palette_gray_valid {
            let palette = self.palette.as_deref().unwrap_or(&[]);
            let trans = self.trans_palette.as_deref().unwrap_or(&[]);
            self.palette_gray.clear();
            for index in 0..self.n_palettes {
                let [r, g, b] = [palette[index * 3], palette[index * 3 + 1], palette[index * 3 + 2]];
                let alpha = if index < self.n_trans_palettes { trans[index] } else { 255 };
                self.palette_gray.push(on_white(luminance(r, g, b), alpha));
            }
            self.palette_gray_valid = true;
        }
        &self.palette_gray
    }

    /// The single tRNS colour of a gray or RGB image, if it has one.
    fn trans_color(&self) -> Option<[u16; 3]> {
        if self.n_trans_palettes != 1 {
            return None;
        }
        let trans = self.trans_palette.as_deref()?;
        let value = |i: usize| match (trans.get(i * 2), trans.get(i * 2 + 1)) {
            (Some(&high), Some(&low)) => Some(u16::from_be_bytes([high, low])),
            _ => None,
        };
        match self.hdr.color_type {
            0 => Some([value(0)?, 0, 0]),
            _ => Some([value(0)?, value(1)?, value(2)?]),
        }
    }

    /// The pixels of the unfiltered scanline as gray, as pngle's `pngle_draw_pixels` gives them
    /// as RGBA and `PngToBmpConverter` turns them into gray.
    fn gray_row(&mut self, out: &mut [u8]) -> Result<(), PngError> {
        let width = self.hdr.width as usize;
        let out = &mut out[..width];
        let depth = self.hdr.depth;
        let color_type = self.hdr.color_type;
        if color_type == 3 {
            let shift_mask = (1u16 << depth) - 1;
            let n = self.n_palettes;
            let line = std::mem::take(&mut self.line);
            let grays = self.palette_gray();
            let mut result = Ok(());
            for (x, pixel) in out.iter_mut().enumerate() {
                let index = usize::from(sample_bits(&line, x, depth, shift_mask));
                match grays.get(index) {
                    Some(&gray) if index < n => *pixel = gray,
                    _ => {
                        result = Err(PngError::ColorIndex);
                        break;
                    }
                }
            }
            self.line = line;
            return result;
        }
        let line = &self.line;
        let trans = self.trans_color();
        let max = (1u32 << depth) - 1;
        let scale = |value: u16| ((u32::from(value) * 255 + max / 2) / max) as u8;
        let channels = self.channels as usize;
        let sample = |x: usize, c: usize| -> u16 {
            match depth {
                16 => {
                    let at = (x * channels + c) * 2;
                    u16::from_be_bytes([line[at], line[at + 1]])
                }
                8 => u16::from(line[x * channels + c]),
                _ => sample_bits(line, x, depth, (1u16 << depth) - 1),
            }
        };
        for (x, pixel) in out.iter_mut().enumerate() {
            let (gray, alpha) = match color_type {
                0 => {
                    let v = sample(x, 0);
                    let alpha = if trans.is_some_and(|t| t[0] == v) { 0 } else { 255 };
                    (scale(v), alpha)
                }
                4 => (scale(sample(x, 0)), scale(sample(x, 1))),
                2 => {
                    let v = [sample(x, 0), sample(x, 1), sample(x, 2)];
                    let alpha = if trans == Some(v) { 0 } else { 255 };
                    (luminance(scale(v[0]), scale(v[1]), scale(v[2])), alpha)
                }
                _ => {
                    let gray = luminance(scale(sample(x, 0)), scale(sample(x, 1)), scale(sample(x, 2)));
                    (gray, scale(sample(x, 3)))
                }
            };
            *pixel = on_white(gray, alpha);
        }
        Ok(())
    }
}

/// Unfilters `bytes`, the next of a scanline from `at`, into `line` in place: the bytes from `at`
/// on are still those of the row above. `upper_left` keeps the bytes of the row above that a
/// Paeth row has overwritten, by position modulo `bpp` (at most 8). An unknown filter leaves the
/// bytes as they are; the row is refused once whole.
fn unfilter(line: &mut [u8], at: usize, filter: u8, bpp: usize, upper_left: &mut [u8; 8], bytes: &[u8]) {
    let end = at + bytes.len();
    match filter {
        // Up and none need no bytes to the left.
        0 => line[at..end].copy_from_slice(bytes),
        2 => {
            for (pixel, &x) in line[at..end].iter_mut().zip(bytes) {
                *pixel = x.wrapping_add(*pixel);
            }
        }
        1 => {
            for (i, &x) in (at..).zip(bytes) {
                let a = if i >= bpp { line[i - bpp] } else { 0 };
                line[i] = x.wrapping_add(a);
            }
        }
        3 => {
            for (i, &x) in (at..).zip(bytes) {
                let a = if i >= bpp { line[i - bpp] } else { 0 };
                line[i] = x.wrapping_add(((u16::from(a) + u16::from(line[i])) / 2) as u8);
            }
        }
        4 => {
            for (i, &x) in (at..).zip(bytes) {
                let up = line[i];
                let (a, c) = if i >= bpp { (line[i - bpp], upper_left[i % bpp]) } else { (0, 0) };
                upper_left[i % bpp] = up;
                line[i] = x.wrapping_add(paeth(a, up, c));
            }
        }
        _ => line[at..end].copy_from_slice(bytes),
    }
}

/// Sample `x` of `depth` bits (1, 2 or 4) of a scanline, the first in the high bits.
fn sample_bits(line: &[u8], x: usize, depth: u8, mask: u16) -> u16 {
    let bit = x * usize::from(depth);
    let shift = 8 - usize::from(depth) - bit % 8;
    (u16::from(line[bit / 8]) >> shift) & mask
}

impl<R: Read> RowSource for PngRows<R> {
    fn info(&self) -> SourceInfo {
        SourceInfo { width: self.hdr.width, height: self.hdr.height }
    }

    fn next_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        if self.rows_done >= self.hdr.height {
            return Err(ConvertError::InvalidData);
        }
        if let Stop::InputEnded = self.read_to(Goal::Row, should_abort)? {
            return Err(ConvertError::Png(PngError::Incomplete));
        }
        if self.filter.is_some_and(|filter| filter > 4) {
            return Err(ConvertError::Png(PngError::FilterType));
        }
        let mut gray = std::mem::take(&mut self.gray);
        let result = self.gray_row(&mut gray);
        self.gray = gray;
        result.map_err(ConvertError::Png)?;
        (self.filled, self.filter) = (0, None);
        self.rows_done += 1;
        Ok(&self.gray)
    }

    /// Reads the rest of the file: the end of the zlib stream with its checksum, the chunks after
    /// the image and their CRCs, as pngle did. A file that ends without IEND passes.
    fn finish(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        self.read_to(Goal::End, should_abort).map(|_| ())
    }
}

/// Reads into `buffer` until it is full or the input ends, as one `FsFile::read`.
fn read_full(input: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match input.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// CRC-32 (IEEE) of `data` continued from `crc`, as `mz_crc32`.
fn crc32(crc: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut crc = !crc;
    for &byte in data {
        crc = TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that gives at most `step` bytes a call.
    struct Pieces<'a> {
        data: &'a [u8],
        step: usize,
    }

    impl Read for Pieces<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let count = buf.len().min(self.step).min(self.data.len());
            buf[..count].copy_from_slice(&self.data[..count]);
            self.data = &self.data[count..];
            Ok(count)
        }
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(crc32(0, kind), data);
        out.extend_from_slice(&crc.to_be_bytes());
        out
    }

    /// A zlib stream of one stored block.
    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01, 1];
        let len = data.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(data);
        let (mut s1, mut s2) = (1u32, 0u32);
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
        out
    }

    fn png(width: u32, height: u32, depth: u8, color_type: u8, extra: &[Vec<u8>], raw: &[u8]) -> Vec<u8> {
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color_type, 0, 0, 0]);
        let mut out = SIGNATURE.to_vec();
        out.extend(chunk(b"IHDR", &ihdr));
        for c in extra {
            out.extend_from_slice(c);
        }
        out.extend(chunk(b"IDAT", &zlib_stored(raw)));
        out.extend(chunk(b"IEND", &[]));
        out
    }

    /// The gray rows of `file` read `step` bytes at a time, or the error.
    fn decode(file: &[u8], step: usize) -> Result<Vec<u8>, ConvertError> {
        let config = ConvertConfig::default();
        let mut rows = PngRows::new(Pieces { data: file, step }, &config, &mut || false)?;
        let SourceInfo { width, height } = rows.info();
        let mut gray = vec![0u8; (width * height) as usize];
        for row in gray.chunks_exact_mut(width as usize) {
            row.copy_from_slice(rows.next_row(&mut || false)?);
        }
        rows.finish(&mut || false)?;
        Ok(gray)
    }

    fn png_error(result: Result<Vec<u8>, ConvertError>) -> Option<PngError> {
        match result {
            Err(ConvertError::Png(error)) => Some(error),
            _ => None,
        }
    }

    #[test]
    fn filters_and_pixels_of_a_small_gray_image() {
        // 3 x 3, 8-bit gray: filters None, Sub and Up.
        let raw = [0, 10, 20, 30, 1, 5, 5, 5, 2, 1, 1, 1];
        let file = png(3, 3, 8, 0, &[], &raw);
        for step in [1, 7, file.len()] {
            assert_eq!(decode(&file, step).unwrap(), [10, 20, 30, 5, 10, 15, 6, 11, 16], "step {step}");
        }
    }

    #[test]
    fn average_and_paeth_filters() {
        // 2 x 2 RGB, 8 bits: the second row Average, then Paeth on the same bytes.
        let first = [0, 10, 20, 30, 40, 50, 60];
        for (filter, expected) in [(3, [5, 10, 15, 22, 30, 37]), (4, [10, 20, 30, 40, 50, 60])] {
            let mut raw = first.to_vec();
            raw.extend_from_slice(&[filter, 0, 0, 0, 0, 0, 0]);
            let file = png(2, 2, 8, 2, &[], &raw);
            let gray = decode(&file, 5).unwrap();
            let rgb = |p: &[u8]| luminance(p[0], p[1], p[2]);
            assert_eq!(gray[2..], [rgb(&expected[..3]), rgb(&expected[3..])], "filter {filter}");
        }
    }

    #[test]
    fn palette_with_transparency() {
        let plte = chunk(b"PLTE", &[255, 0, 0, 0, 255, 0]);
        let trns = chunk(b"tRNS", &[128]);
        // 2-bit indices 0, 1, 0, 1.
        let file = png(4, 1, 2, 3, &[plte, trns], &[0, 0b0001_0001]);
        let red = on_white(luminance(255, 0, 0), 128);
        let green = luminance(0, 255, 0);
        assert_eq!(decode(&file, 5).unwrap(), [red, green, red, green]);
        let bad_index = png(4, 1, 2, 3, &[chunk(b"PLTE", &[1, 2, 3])], &[0, 0b0001_0000]);
        assert_eq!(png_error(decode(&bad_index, 100)), Some(PngError::ColorIndex));
    }

    #[test]
    fn damaged_files_are_refused_as_pngle_refuses_them() {
        let mut file = png(2, 1, 8, 0, &[], &[0, 1, 2]);
        let crc_at = 8 + 8 + 13;
        file[crc_at] ^= 0xFF;
        assert_eq!(png_error(decode(&file, 100)), Some(PngError::Crc));
        let filter = png(2, 1, 8, 0, &[], &[5, 1, 2]);
        assert_eq!(png_error(decode(&filter, 100)), Some(PngError::FilterType));
        let depth = png(2, 1, 3, 0, &[], &[0, 1, 2]);
        assert_eq!(png_error(decode(&depth, 100)), Some(PngError::BitDepth));
        let no_plte = png(2, 1, 8, 3, &[], &[0, 0, 0]);
        assert_eq!(png_error(decode(&no_plte, 100)), Some(PngError::NoPlte));
        let mut signature = png(2, 1, 8, 0, &[], &[0, 1, 2]);
        signature[7] = 0x0B;
        assert!(matches!(decode(&signature, 100), Err(ConvertError::Unsupported)));
    }

    #[test]
    fn interlaced_files_are_refused() {
        let mut file = png(3, 3, 8, 0, &[], &[0; 12]);
        file[8 + 8 + 12] = 1;
        let crc = crc32(0, &file[12..29]);
        file[29..33].copy_from_slice(&crc.to_be_bytes());
        assert!(matches!(decode(&file, 4), Err(ConvertError::Unsupported)));
    }

    #[test]
    fn crc32_of_iend() {
        assert_eq!(crc32(0, b"IEND"), 0xAE42_6082);
    }
}
