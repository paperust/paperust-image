//! Streaming PNG decoder: a literal port of pngle 1.0.2 (kikuchan, MIT), the decoder of the
//! C++ firmware. Bytes are fed in pieces of any size; every pixel goes to a [`PngSink`] as RGBA
//! as soon as its scanline bytes are unfiltered. Memory does not depend on the image height:
//! one scanline and a few bytes (`scanline_ringbuf`), the inflater of `miniz_oxide` (its 32 KiB
//! dictionary and tables, about 43 KiB), a 1 KiB output buffer, the palette and tRNS.
//!
//! As in the firmware, no display gamma is set, so gAMA is read and has no effect. Where pngle
//! bundles the tinfl inflater of miniz 1.15, the zlib stream goes through
//! `miniz_oxide::inflate::stream` (the inflater the rest of the firmware uses) and inflated
//! bytes are unfiltered as they come out, not when the dictionary is full.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// The buffer the inflater writes into before the bytes are unfiltered.
const INFLATE_OUTPUT: usize = 1024;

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
    /// "Insufficient memory": also a scanline above [`MAX_SCANLINE_BYTES`], which pngle would
    /// try to allocate.
    OutOfMemory,
    /// Not pngle's: the converter's read buffer filled up with bytes the decoder would not take
    /// (`PngToBmpConverter` gives up then), or the file ended before the last row.
    Incomplete,
}

/// IHDR as pngle keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PngHeader {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
    pub color_type: u8,
    pub compression: u8,
    pub filter: u8,
    pub interlace: u8,
}

/// The callbacks of pngle.
pub(crate) trait PngSink {
    /// After IHDR (`pngle_init_callback_t`).
    fn init(&mut self, header: &PngHeader);
    /// One pixel at (`x`, `y`), covering `w` × `h` in an interlaced pass
    /// (`pngle_draw_callback_t`).
    fn draw(&mut self, x: u32, y: u32, w: u32, h: u32, rgba: [u8; 4]);
}

/// Largest scanline accepted. The converter's 2048-pixel limit needs 16 KiB at most (RGBA, 16
/// bits); wider lines are what pngle's `calloc` fails on in the firmware.
pub const MAX_SCANLINE_BYTES: u64 = 64 * 1024;

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const INTERLACE_OFF_X: [u32; 8] = [0, 0, 4, 0, 2, 0, 1, 0];
const INTERLACE_OFF_Y: [u32; 8] = [0, 0, 0, 4, 0, 2, 0, 1];
const INTERLACE_DIV_X: [u32; 8] = [1, 8, 8, 4, 4, 2, 2, 1];
const INTERLACE_DIV_Y: [u32; 8] = [1, 8, 8, 8, 4, 4, 2, 2];

const CHUNK_IHDR: u32 = u32::from_be_bytes(*b"IHDR");
const CHUNK_PLTE: u32 = u32::from_be_bytes(*b"PLTE");
const CHUNK_IDAT: u32 = u32::from_be_bytes(*b"IDAT");
const CHUNK_IEND: u32 = u32::from_be_bytes(*b"IEND");
const CHUNK_TRNS: u32 = u32::from_be_bytes(*b"tRNS");
const CHUNK_GAMA: u32 = u32::from_be_bytes(*b"gAMA");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Error(PngError),
    Eof,
    Initial,
    FindChunkHeader,
    HandleChunk,
    Crc,
}

fn u32_clamp_add(a: u32, b: u32, top: u32) -> u32 {
    match a.checked_add(b) {
        Some(v) if v <= top => v,
        _ => top,
    }
}

fn paeth(a: i32, b: i32, c: i32) -> i32 {
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// `pngle_t`. On the heap: the inflater (its 32 KiB dictionary and tables), its output buffer,
/// one scanline, the palette and tRNS.
pub(crate) struct PngDecoder {
    hdr: PngHeader,
    /// 0 until IHDR is read.
    channels: u32,
    palette: Option<Vec<u8>>,
    n_palettes: usize,
    trans_palette: Option<Vec<u8>>,
    n_trans_palettes: usize,
    state: State,
    chunk_type: u32,
    chunk_remain: u32,
    crc32: u32,
    ringbuf: Vec<u8>,
    ringbuf_cidx: usize,
    remain_bytes_to_render: i32,
    filter_type: i32,
    drawing_x: u32,
    drawing_y: u32,
    interlace_pass: usize,
    /// An IDAT chunk was seen (`next_out != NULL` in pngle).
    idat_seen: bool,
    inflater: Box<InflateState>,
    /// The end of the zlib stream was reached: IDAT bytes after it are not taken, as tinfl took
    /// none once it was done.
    inflate_done: bool,
    out_buf: Vec<u8>,
}

impl PngDecoder {
    /// `pngle_new`.
    pub(crate) fn new() -> Self {
        Self {
            hdr: PngHeader::default(),
            channels: 0,
            palette: None,
            n_palettes: 0,
            trans_palette: None,
            n_trans_palettes: 0,
            state: State::Initial,
            chunk_type: 0,
            chunk_remain: 0,
            crc32: 0,
            ringbuf: Vec::new(),
            ringbuf_cidx: 0,
            remain_bytes_to_render: -1,
            filter_type: -1,
            drawing_x: 0,
            drawing_y: 0,
            interlace_pass: 0,
            idat_seen: false,
            inflater: InflateState::new_boxed(DataFormat::Zlib),
            inflate_done: false,
            out_buf: vec![0; INFLATE_OUTPUT],
        }
    }

    /// `pngle_feed`: decodes what it can of `data` and returns how many bytes it took; the rest
    /// must be fed again with more after it. An error is final.
    pub(crate) fn feed(&mut self, data: &[u8], sink: &mut dyn PngSink) -> Result<usize, PngError> {
        let mut pos = 0;
        let mut last_state = self.state;
        while pos < data.len() {
            let taken = self.feed_internal(&data[pos..], sink)?;
            if taken == 0 && last_state == self.state {
                break;
            }
            last_state = self.state;
            pos += taken;
        }
        Ok(pos)
    }

    fn fail(&mut self, error: PngError) -> PngError {
        self.state = State::Error(error);
        error
    }

    fn feed_internal(&mut self, buf: &[u8], sink: &mut dyn PngSink) -> Result<usize, PngError> {
        match self.state {
            State::Error(error) => Err(error),
            State::Eof => Ok(buf.len()),
            State::Initial => {
                if buf.len() < SIGNATURE.len() {
                    return Ok(0);
                }
                if buf[..8] != SIGNATURE {
                    return Err(self.fail(PngError::Signature));
                }
                self.state = State::FindChunkHeader;
                Ok(SIGNATURE.len())
            }
            State::FindChunkHeader => {
                if buf.len() < 8 {
                    return Ok(0);
                }
                self.chunk_remain = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
                self.chunk_type = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                self.crc32 = crc32(0, &buf[4..8]);
                self.state = State::HandleChunk;
                self.check_chunk_header()?;
                Ok(8)
            }
            State::HandleChunk => {
                let len = buf.len().min(self.chunk_remain as usize);
                let consumed = self.handle_chunk(&buf[..len], sink)?;
                if consumed > 0 {
                    if (self.chunk_remain as usize) < consumed {
                        return Err(self.fail(PngError::Overconsumed));
                    }
                    self.chunk_remain -= consumed as u32;
                    self.crc32 = crc32(self.crc32, &buf[..consumed]);
                }
                if self.chunk_remain == 0 {
                    self.state = State::Crc;
                }
                Ok(consumed)
            }
            State::Crc => {
                if buf.len() < 4 {
                    return Ok(0);
                }
                if u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) != self.crc32 {
                    return Err(self.fail(PngError::Crc));
                }
                self.state = if self.chunk_type == CHUNK_IEND { State::Eof } else { State::FindChunkHeader };
                Ok(4)
            }
        }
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
        match error {
            Some(error) => Err(self.fail(error)),
            None => Ok(()),
        }
    }

    /// `pngle_handle_chunk`: the bytes of the current chunk it took (0: wants more at once).
    fn handle_chunk(&mut self, buf: &[u8], sink: &mut dyn PngSink) -> Result<usize, PngError> {
        match self.chunk_type {
            CHUNK_IHDR => {
                if buf.len() < 13 {
                    return Ok(0);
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
                let depth = self.hdr.depth;
                let (channels, depth_ok) = match self.hdr.color_type {
                    0 => (1, matches!(depth, 1 | 2 | 4 | 8 | 16)),
                    2 => (3, matches!(depth, 8 | 16)),
                    3 => (1, matches!(depth, 1 | 2 | 4 | 8)),
                    4 => (2, matches!(depth, 8 | 16)),
                    6 => (4, matches!(depth, 8 | 16)),
                    _ => return Err(self.fail(PngError::ColorType)),
                };
                self.channels = channels;
                if !depth_ok {
                    return Err(self.fail(PngError::BitDepth));
                }
                if self.hdr.compression != 0 {
                    return Err(self.fail(PngError::Compression));
                }
                if self.hdr.filter != 0 {
                    return Err(self.fail(PngError::FilterMethod));
                }
                self.set_interlace_pass(if self.hdr.interlace != 0 { 1 } else { 0 })?;
                sink.init(&self.hdr);
                Ok(13)
            }
            CHUNK_IDAT => {
                if buf.is_empty() || self.inflate_done {
                    return Ok(0);
                }
                let mut taken = 0;
                loop {
                    let result = inflate(&mut self.inflater, &buf[taken..], &mut self.out_buf, MZFlush::None);
                    taken += result.bytes_consumed;
                    match result.status {
                        Ok(MZStatus::StreamEnd) => self.inflate_done = true,
                        // No progress without more input.
                        Ok(_) | Err(MZError::Buf) => {}
                        Err(_) => return Err(self.fail(PngError::Inflate)),
                    }
                    let written = result.bytes_written;
                    if written > 0 {
                        let out_buf = std::mem::take(&mut self.out_buf);
                        let drawn = self.on_data(&out_buf[..written], sink);
                        self.out_buf = out_buf;
                        drawn?;
                    }
                    let stalled = result.bytes_consumed == 0 && written == 0;
                    // A full output buffer may leave inflated bytes waiting in the inflater.
                    let drained = taken == buf.len() && written < self.out_buf.len();
                    if self.inflate_done || stalled || drained {
                        break;
                    }
                }
                Ok(taken)
            }
            CHUNK_PLTE => {
                if buf.len() < 3 {
                    return Ok(0);
                }
                let at = self.n_palettes * 3;
                let entry = self.palette.as_mut().and_then(|palette| palette.get_mut(at..at + 3));
                // The chunk length was checked against the palette's size.
                let Some(entry) = entry else { return Err(self.fail(PngError::Overconsumed)) };
                entry.copy_from_slice(&buf[..3]);
                self.n_palettes += 1;
                Ok(3)
            }
            CHUNK_IEND => Ok(0),
            CHUNK_TRNS => {
                let consume = match self.hdr.color_type {
                    3 => 1,
                    0 => 2,
                    2 => 6,
                    _ => return Err(self.fail(PngError::TrnsProhibited)),
                };
                if buf.len() < consume {
                    return Ok(0);
                }
                let at = self.n_trans_palettes;
                let entry = self.trans_palette.as_mut().and_then(|trans| trans.get_mut(at..at + consume));
                let Some(entry) = entry else { return Err(self.fail(PngError::Overconsumed)) };
                entry.copy_from_slice(&buf[..consume]);
                self.n_trans_palettes += 1;
                Ok(consume)
            }
            // Gamma correction is off without a display gamma, which the firmware never sets.
            CHUNK_GAMA => Ok(if buf.len() < 4 { 0 } else { 4 }),
            _ => Ok(buf.len()),
        }
    }

    fn bytes_per_pixel(&self) -> usize {
        ((self.channels * u32::from(self.hdr.depth)).div_ceil(8)) as usize
    }

    /// `set_interlace_pass`: a scanline buffer for the pass, drawing from its first pixel.
    fn set_interlace_pass(&mut self, pass: usize) -> Result<(), PngError> {
        self.interlace_pass = pass;
        let bytes_per_pixel = self.bytes_per_pixel();
        // uint32_t arithmetic, as in C.
        let pixels =
            self.hdr.width.wrapping_sub(INTERLACE_OFF_X[pass]).wrapping_add(INTERLACE_DIV_X[pass]).wrapping_sub(1)
                / INTERLACE_DIV_X[pass];
        let stride = (u64::from(pixels) * u64::from(self.channels) * u64::from(self.hdr.depth)).div_ceil(8);
        if stride > MAX_SCANLINE_BYTES {
            return Err(self.fail(PngError::OutOfMemory));
        }
        let size = stride as usize + bytes_per_pixel * 2;
        self.ringbuf.clear();
        if self.ringbuf.try_reserve_exact(size).is_err() {
            return Err(self.fail(PngError::OutOfMemory));
        }
        self.ringbuf.resize(size, 0);
        self.drawing_x = INTERLACE_OFF_X[pass];
        self.drawing_y = INTERLACE_OFF_Y[pass];
        self.filter_type = -1;
        self.ringbuf_cidx = 0;
        self.remain_bytes_to_render = -1;
        Ok(())
    }

    fn ringbuf_push(&mut self, value: u8) {
        self.ringbuf[self.ringbuf_cidx] = value;
        self.ringbuf_cidx = (self.ringbuf_cidx + 1) % self.ringbuf.len();
    }

    /// `pngle_on_data`: unfilters inflated bytes into the scanline buffer and draws every pixel
    /// completed.
    fn on_data(&mut self, data: &[u8], sink: &mut dyn PngSink) -> Result<(), PngError> {
        let bytes_per_pixel = self.bytes_per_pixel();
        let mut p = 0;
        while p < data.len() {
            let pass = self.interlace_pass;
            if self.drawing_x >= self.hdr.width {
                // A new row.
                self.drawing_x = INTERLACE_OFF_X[pass];
                self.drawing_y = u32_clamp_add(self.drawing_y, INTERLACE_DIV_Y[pass], self.hdr.height);
                self.filter_type = -1;
            }
            if self.drawing_x >= self.hdr.width || self.drawing_y >= self.hdr.height {
                if pass == 0 || pass >= 7 {
                    // The image is complete: the rest is ignored.
                    return Ok(());
                }
                // An empty pass has no filter bytes either.
                self.set_interlace_pass(pass + 1)?;
                continue;
            }
            if self.filter_type < 0 {
                if data[p] > 4 {
                    return Err(self.fail(PngError::FilterType));
                }
                self.filter_type = i32::from(data[p]);
                p += 1;
                // Sentinel bytes for the new line.
                for _ in 0..bytes_per_pixel {
                    self.ringbuf_push(0);
                }
                continue;
            }
            let size = self.ringbuf.len();
            let cidx = self.ringbuf_cidx;
            let bidx = (cidx + bytes_per_pixel) % size;
            let aidx = (cidx + size - bytes_per_pixel) % size;
            let c = self.ringbuf[cidx]; // left-up
            let b = self.ringbuf[bidx]; // up
            let a = self.ringbuf[aidx]; // left
            let x = data[p];
            p += 1;
            let x = match self.filter_type {
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => x.wrapping_add(paeth(i32::from(a), i32::from(b), i32::from(c)) as u8),
                _ => x,
            };
            self.ringbuf_push(x);
            if self.remain_bytes_to_render < 0 {
                self.remain_bytes_to_render = bytes_per_pixel as i32;
            }
            self.remain_bytes_to_render -= 1;
            if self.remain_bytes_to_render == 0 {
                let xidx = (self.ringbuf_cidx + size - bytes_per_pixel) % size;
                self.draw_pixels(xidx, sink)?;
                self.remain_bytes_to_render = -1;
            }
        }
        Ok(())
    }

    /// `get_value`: the next sample of `depth` bits from the scanline buffer.
    fn get_value(&self, ridx: &mut usize, bitcount: &mut u32, depth: u8) -> u16 {
        let size = self.ringbuf.len();
        match depth {
            1 | 2 | 4 => {
                if *bitcount >= 8 {
                    *bitcount = 0;
                    *ridx = (*ridx + 1) % size;
                }
                *bitcount += u32::from(depth);
                let mask = (1u8 << depth) - 1;
                let shift = 8 - *bitcount;
                u16::from((self.ringbuf[*ridx] >> shift) & mask)
            }
            8 => {
                let v = self.ringbuf[*ridx];
                *ridx = (*ridx + 1) % size;
                u16::from(v)
            }
            16 => {
                let high = self.ringbuf[*ridx];
                *ridx = (*ridx + 1) % size;
                let low = self.ringbuf[*ridx];
                *ridx = (*ridx + 1) % size;
                u16::from_be_bytes([high, low])
            }
            _ => 0,
        }
    }

    /// `is_trans_color`: the single tRNS colour of a gray or RGB image.
    fn is_trans_color(&self, value: &[u16]) -> bool {
        if self.n_trans_palettes != 1 {
            return false;
        }
        let Some(trans) = &self.trans_palette else { return false };
        value.iter().enumerate().all(|(i, &v)| match (trans.get(i * 2), trans.get(i * 2 + 1)) {
            (Some(&high), Some(&low)) => u32::from(v) == u32::from(high) * 0x100 + u32::from(low),
            _ => false,
        })
    }

    /// `pngle_draw_pixels`: the pixels of the bytes completed at `xidx`.
    fn draw_pixels(&mut self, mut xidx: usize, sink: &mut dyn PngSink) -> Result<(), PngError> {
        let mut v = [0u16; 4];
        let mut bitcount = 0u32;
        let depth = self.hdr.depth;
        let color_type = self.hdr.color_type;
        let pixel_depth = if color_type & 1 != 0 { 8 } else { depth };
        let maxval = ((1u32 << pixel_depth) - 1) as u16;
        let mut n_pixels: i32 = if depth == 16 { 1 } else { i32::from(8 / depth.max(1)) };
        let pass = self.interlace_pass;
        loop {
            let more = n_pixels > 0;
            n_pixels -= 1;
            if !more || self.drawing_x >= self.hdr.width {
                return Ok(());
            }
            for value in v.iter_mut().take(self.channels as usize) {
                *value = self.get_value(&mut xidx, &mut bitcount, depth);
            }
            if color_type & 2 != 0 {
                if color_type & 1 != 0 {
                    // Indexed colour.
                    let index = usize::from(v[0]);
                    if index >= self.n_palettes {
                        return Err(self.fail(PngError::ColorIndex));
                    }
                    let entry = self.palette.as_deref().and_then(|palette| palette.get(index * 3..index * 3 + 3));
                    let Some(&[r, g, b]) = entry else { return Err(self.fail(PngError::ColorIndex)) };
                    let entry = [r, g, b];
                    v[0] = u16::from(entry[0]);
                    v[1] = u16::from(entry[1]);
                    v[2] = u16::from(entry[2]);
                    v[3] = match &self.trans_palette {
                        Some(trans) if index < self.n_trans_palettes => u16::from(trans[index]),
                        _ => maxval,
                    };
                } else if color_type & 4 == 0 {
                    // Truecolour without alpha: tRNS or opaque.
                    v[3] = if self.is_trans_color(&v[..3]) { 0 } else { maxval };
                }
            } else {
                v[3] = if color_type & 4 != 0 {
                    v[1]
                } else if self.is_trans_color(&v[..1]) {
                    0
                } else {
                    maxval
                };
                v[1] = v[0];
                v[2] = v[0];
            }
            let max = u32::from(maxval);
            let scale = |value: u16| ((u32::from(value) * 255 + max / 2) / max) as u8;
            let rgba = [scale(v[0]), scale(v[1]), scale(v[2]), scale(v[3])];
            let w = (INTERLACE_DIV_X[pass] - INTERLACE_OFF_X[pass]).min(self.hdr.width - self.drawing_x);
            let h = (INTERLACE_DIV_Y[pass] - INTERLACE_OFF_Y[pass]).min(self.hdr.height.saturating_sub(self.drawing_y));
            sink.draw(self.drawing_x, self.drawing_y, w, h, rgba);
            self.drawing_x = u32_clamp_add(self.drawing_x, INTERLACE_DIV_X[pass], self.hdr.width);
        }
    }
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

    #[derive(Default)]
    struct Pixels {
        header: Option<PngHeader>,
        pixels: Vec<(u32, u32, [u8; 4])>,
    }

    impl PngSink for Pixels {
        fn init(&mut self, header: &PngHeader) {
            self.header = Some(*header);
        }

        fn draw(&mut self, x: u32, y: u32, _w: u32, _h: u32, rgba: [u8; 4]) {
            self.pixels.push((x, y, rgba));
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

    fn decode(file: &[u8], step: usize) -> (Result<(), PngError>, Pixels) {
        let mut decoder = PngDecoder::new();
        let mut sink = Pixels::default();
        let mut buffer = Vec::new();
        for piece in file.chunks(step) {
            buffer.extend_from_slice(piece);
            match decoder.feed(&buffer, &mut sink) {
                Ok(taken) => {
                    buffer.drain(..taken);
                }
                Err(error) => return (Err(error), sink),
            }
        }
        (Ok(()), sink)
    }

    #[test]
    fn filters_and_pixels_of_a_small_gray_image() {
        // 3 × 3, 8-bit gray: filters None, Sub and Up.
        let raw = [0, 10, 20, 30, 1, 5, 5, 5, 2, 1, 1, 1];
        let file = png(3, 3, 8, 0, &[], &raw);
        for step in [1, 7, file.len()] {
            let (result, sink) = decode(&file, step);
            result.unwrap();
            assert_eq!(sink.header.unwrap().width, 3);
            let grays: Vec<u8> = sink.pixels.iter().map(|p| p.2[0]).collect();
            assert_eq!(grays, [10, 20, 30, 5, 10, 15, 6, 11, 16], "step {step}");
        }
    }

    #[test]
    fn palette_with_transparency() {
        let plte = chunk(b"PLTE", &[255, 0, 0, 0, 255, 0]);
        let trns = chunk(b"tRNS", &[128]);
        // 2-bit indices 0, 1, 0, 1.
        let file = png(4, 1, 2, 3, &[plte, trns], &[0, 0b0001_0001]);
        let (result, sink) = decode(&file, 5);
        result.unwrap();
        let rgba: Vec<[u8; 4]> = sink.pixels.iter().map(|p| p.2).collect();
        assert_eq!(rgba, [[255, 0, 0, 128], [0, 255, 0, 255], [255, 0, 0, 128], [0, 255, 0, 255]]);
        let bad_index = png(4, 1, 2, 3, &[chunk(b"PLTE", &[1, 2, 3])], &[0, 0b0001_0000]);
        assert_eq!(decode(&bad_index, 100).0, Err(PngError::ColorIndex));
    }

    #[test]
    fn damaged_files_are_refused_as_pngle_refuses_them() {
        let mut file = png(2, 1, 8, 0, &[], &[0, 1, 2]);
        let crc_at = 8 + 8 + 13;
        file[crc_at] ^= 0xFF;
        assert_eq!(decode(&file, 100).0, Err(PngError::Crc));
        let filter = png(2, 1, 8, 0, &[], &[5, 1, 2]);
        assert_eq!(decode(&filter, 100).0, Err(PngError::FilterType));
        let depth = png(2, 1, 3, 0, &[], &[0, 1, 2]);
        assert_eq!(decode(&depth, 100).0, Err(PngError::BitDepth));
        let no_plte = png(2, 1, 8, 3, &[], &[0, 0, 0]);
        assert_eq!(decode(&no_plte, 100).0, Err(PngError::NoPlte));
        assert_eq!(decode(b"\x89PNG\r\n\x1a\x0b", 100).0, Err(PngError::Signature));
    }

    #[test]
    fn interlaced_passes_cover_every_pixel_once() {
        // 3 × 3, 8-bit gray, Adam7: passes 1, 4, 5, 6, 7 are not empty.
        let mut raw = Vec::new();
        let value = |x: u32, y: u32| (y * 3 + x) as u8;
        let passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
        for (x0, y0, dx, dy) in passes {
            for y in (y0..3).step_by(dy) {
                let row: Vec<u8> = (x0..3).step_by(dx).map(|x| value(x as u32, y as u32)).collect();
                if !row.is_empty() {
                    raw.push(0);
                    raw.extend(row);
                }
            }
        }
        let mut file = png(3, 3, 8, 0, &[], &raw);
        // Interlace method 1 in IHDR, with its CRC.
        file[8 + 8 + 12] = 1;
        let crc = crc32(0, &file[12..29]);
        file[29..33].copy_from_slice(&crc.to_be_bytes());
        let (result, sink) = decode(&file, 4);
        result.unwrap();
        let mut seen: Vec<(u32, u32, u8)> = sink.pixels.iter().map(|p| (p.0, p.1, p.2[0])).collect();
        seen.sort_unstable();
        let expected: Vec<(u32, u32, u8)> = (0..3).flat_map(|x| (0..3).map(move |y| (x, y, value(x, y)))).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn crc32_of_iend() {
        assert_eq!(crc32(0, b"IEND"), 0xAE42_6082);
    }
}
