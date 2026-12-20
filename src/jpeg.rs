//! Baseline JPEG decoding one MCU at a time: a port of picojpeg (public domain, Rich Geldreich)
//! as the C++ firmware uses it, in its grayscale-only mode: luma blocks get the full Huffman
//! decode and Winograd IDCT, chroma blocks are only parsed past.
//!
//! The arithmetic is C's: values stored in `int16` wrap, sums inside the IDCT descale are
//! `int`, table offsets are `uint8`. Every such store is spelled out with `as`, so the output
//! matches its snapshots, first made by the C++ decoder (`tests/snapshots.rs`). The Huffman
//! value tables are all 256 entries long (C has 16 for DC): canonical tables never index past
//! their code count, so this changes nothing, but no index into them needs a proof to be safe.

use std::io::{ErrorKind, Read};

use crate::convert::{ConvertConfig, ConvertError};
use crate::pipeline::{RowSource, SourceInfo};

/// Why a JPEG cannot be decoded; the picojpeg error codes that the decoder can return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JpegError {
    NoMoreBlocks,
    BadPrecision,
    BadHeight,
    BadWidth,
    TooManyComponents,
    BadSofLength,
    BadSosLength,
    BadSosCompId,
    NoArithmeticSupport,
    UnexpectedMarker,
    NotJpeg,
    UnsupportedMarker,
    UndefinedQuantTable,
    UndefinedHuffTable,
    UnsupportedColorspace,
    UnsupportedSampFactors,
    DecodeError,
    BadRestartMarker,
    StreamReadError,
    UnsupportedQuantTable,
    /// Progressive JPEG: not handled by this decoder.
    UnsupportedMode,
}

/// How the blocks of an MCU cover the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanType {
    Grayscale,
    YH1V1,
    YH2V1,
    YH1V2,
    YH2V2,
}

/// What the frame header says, once the decoder is ready for the first MCU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub width: u16,
    pub height: u16,
    pub components: u8,
    pub mcus_per_row: u16,
    pub mcus_per_col: u16,
    pub scan_type: ScanType,
    /// MCU size in pixels: 8 or 16 each way.
    pub mcu_width: u8,
    pub mcu_height: u8,
}

const MAX_WIDTH: u16 = 16384;
const MAX_HEIGHT: u16 = 16384;
const MAX_COMPS_IN_SCAN: u8 = 3;
const IN_BUF_SIZE: usize = 256;
/// Bytes kept free at the front of the input buffer for putting bytes back.
const IN_BUF_RESERVE: u8 = 4;

const M_SOF0: u8 = 0xC0;
const M_SOF2: u8 = 0xC2;
const M_SOF3: u8 = 0xC3;
const M_SOF5: u8 = 0xC5;
const M_SOF7: u8 = 0xC7;
const M_JPG: u8 = 0xC8;
const M_SOF9: u8 = 0xC9;
const M_SOF11: u8 = 0xCB;
const M_SOF13: u8 = 0xCD;
const M_SOF15: u8 = 0xCF;
const M_DHT: u8 = 0xC4;
const M_DAC: u8 = 0xCC;
const M_RST0: u8 = 0xD0;
const M_RST7: u8 = 0xD7;
const M_SOI: u8 = 0xD8;
const M_EOI: u8 = 0xD9;
const M_SOS: u8 = 0xDA;
const M_DQT: u8 = 0xDB;
const M_DRI: u8 = 0xDD;
const M_TEM: u8 = 0x01;

#[rustfmt::skip]
const ZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48,
    41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23,
    30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Scale factors of the Winograd IDCT, folded into the quantization tables.
#[rustfmt::skip]
const WINOGRAD_QUANT: [u8; 64] = [
    128, 178, 178, 167, 246, 167, 151, 232, 232, 151, 128, 209, 219, 209, 128, 101, 178, 197, 197, 178, 101, 69,
    139, 167, 177, 167, 139, 69, 35, 96, 131, 151, 151, 131, 96, 35, 49, 91, 118, 128, 118, 91, 49, 46,
    81, 101, 101, 81, 46, 42, 69, 79, 69, 42, 35, 54, 54, 35, 28, 37, 28, 19, 19, 10,
];

const EXTEND_TEST: [u16; 16] = [
    0, 0x0001, 0x0002, 0x0004, 0x0008, 0x0010, 0x0020, 0x0040, 0x0080, 0x0100, 0x0200, 0x0400, 0x0800, 0x1000, 0x2000,
    0x4000,
];
const EXTEND_OFFSET: [i16; 16] =
    [0, -1, -3, -7, -15, -31, -63, -127, -255, -511, -1023, -2047, -4095, -8191, -16383, -32767];

fn huff_extend(x: u16, s: u8) -> i16 {
    let (test, offset) = if s < 16 { (EXTEND_TEST[usize::from(s)], EXTEND_OFFSET[usize::from(s)]) } else { (0, 0) };
    if x < test { (x as i16).wrapping_add(offset) } else { x as i16 }
}

/// `x << n` stored in an `unsigned short`.
fn shl16(x: u16, n: u8) -> u16 {
    (u32::from(x) << n) as u16
}

/// `(int16)((w * k + 128) >> 8)` with `long` arithmetic: the multiplies of the Winograd IDCT.
fn imul(w: i16, k: i32) -> i16 {
    ((i32::from(w) * k + 128) >> 8) as i16
}

/// The C `clamp(int16)` to a byte.
fn clamp(s: i16) -> u8 {
    s.clamp(0, 255) as u8
}

/// `PJPG_DESCALE(x) + 128` on an `int`, passed on as `int16`.
fn descale(x: i32) -> i16 {
    (((x + 64) >> 7) + 128) as i16
}

#[derive(Debug, Clone, Copy, Default)]
struct HuffTable {
    min_code: [u16; 16],
    max_code: [u16; 16],
    val_ptr: [u8; 16],
}

/// The decoder of one image. About 3.5 KiB, whatever the image size.
pub struct JpegDecoder<R> {
    input: R,
    coeff: [i16; 64],
    mcu: [u8; 256],
    quant: [[i16; 64]; 2],
    last_dc: [i16; 3],
    huff: [HuffTable; 4],
    huff_val: [[u8; 256]; 4],
    valid_huff_tables: u8,
    valid_quant_tables: u8,
    tem_flag: u8,
    in_buf: [u8; IN_BUF_SIZE],
    in_buf_ofs: u8,
    in_buf_left: u8,
    bit_buf: u16,
    bits_left: u8,
    image_x: u16,
    image_y: u16,
    comps_in_frame: u8,
    comp_ident: [u8; 3],
    comp_h_samp: [u8; 3],
    comp_v_samp: [u8; 3],
    comp_quant: [u8; 3],
    restart_interval: u16,
    next_restart_num: u16,
    restarts_left: u16,
    comps_in_scan: u8,
    comp_list: [u8; 3],
    comp_dc_tab: [u8; 3],
    comp_ac_tab: [u8; 3],
    scan_type: ScanType,
    max_blocks_per_mcu: u8,
    max_mcu_x: u8,
    max_mcu_y: u8,
    mcus_per_row: u16,
    mcus_per_col: u16,
    remaining_x: u16,
    remaining_y: u16,
    mcu_org: [u8; 6],
    /// A read error of the input, reported by the next call.
    stream_error: bool,
}

impl<R: Read> JpegDecoder<R> {
    /// Reads the headers up to the first scan.
    pub fn new(input: R) -> Result<Self, JpegError> {
        let mut decoder = Self {
            input,
            coeff: [0; 64],
            mcu: [0; 256],
            quant: [[0; 64]; 2],
            last_dc: [0; 3],
            huff: [HuffTable::default(); 4],
            huff_val: [[0; 256]; 4],
            valid_huff_tables: 0,
            valid_quant_tables: 0,
            tem_flag: 0,
            in_buf: [0; IN_BUF_SIZE],
            in_buf_ofs: 0,
            in_buf_left: 0,
            bit_buf: 0,
            bits_left: 8,
            image_x: 0,
            image_y: 0,
            comps_in_frame: 0,
            comp_ident: [0; 3],
            comp_h_samp: [0; 3],
            comp_v_samp: [0; 3],
            comp_quant: [0; 3],
            restart_interval: 0,
            next_restart_num: 0,
            restarts_left: 0,
            comps_in_scan: 0,
            comp_list: [0; 3],
            comp_dc_tab: [0; 3],
            comp_ac_tab: [0; 3],
            scan_type: ScanType::Grayscale,
            max_blocks_per_mcu: 0,
            max_mcu_x: 0,
            max_mcu_y: 0,
            mcus_per_row: 0,
            mcus_per_col: 0,
            remaining_x: 0,
            remaining_y: 0,
            mcu_org: [0; 6],
            stream_error: false,
        };
        decoder.get_bits1(8);
        decoder.get_bits1(8);
        decoder.checked(|decoder| decoder.locate_sof_marker())?;
        decoder.checked(|decoder| decoder.init_frame())?;
        decoder.checked(|decoder| decoder.init_scan())?;
        Ok(decoder)
    }

    /// Runs a step; a read error of the input wins over the step's own result, as in C.
    fn checked(&mut self, step: impl FnOnce(&mut Self) -> Result<(), JpegError>) -> Result<(), JpegError> {
        let result = step(self);
        if self.stream_error { Err(JpegError::StreamReadError) } else { result }
    }

    pub fn info(&self) -> ImageInfo {
        ImageInfo {
            width: self.image_x,
            height: self.image_y,
            components: self.comps_in_frame,
            mcus_per_row: self.mcus_per_row,
            mcus_per_col: self.mcus_per_col,
            scan_type: self.scan_type,
            mcu_width: self.max_mcu_x,
            mcu_height: self.max_mcu_y,
        }
    }

    /// Luma of the last decoded MCU: 8x8 blocks of 64 bytes, laid out as in picojpeg (offsets 0
    /// and 64 side by side, 128 and 192 below).
    pub fn mcu_luma(&self) -> &[u8; 256] {
        &self.mcu
    }

    /// Decodes the next MCU; [`JpegError::NoMoreBlocks`] after the last one.
    pub fn decode_mcu(&mut self) -> Result<(), JpegError> {
        if self.stream_error {
            return Err(JpegError::StreamReadError);
        }
        if self.remaining_x == 0 && self.remaining_y == 0 {
            return Err(JpegError::NoMoreBlocks);
        }
        self.checked(|decoder| decoder.decode_next_mcu())?;
        self.remaining_x -= 1;
        if self.remaining_x == 0 {
            self.remaining_y = self.remaining_y.wrapping_sub(1);
            if self.remaining_y > 0 {
                self.remaining_x = self.mcus_per_row;
            }
        }
        Ok(())
    }

    // ---- Input -------------------------------------------------------------------------------

    fn fill_in_buf(&mut self) {
        self.in_buf_ofs = IN_BUF_RESERVE;
        self.in_buf_left = 0;
        loop {
            match self.input.read(&mut self.in_buf[usize::from(IN_BUF_RESERVE)..]) {
                Ok(count) => {
                    self.in_buf_left = count as u8;
                    return;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    // Decoding goes on over the missing bytes; the next call reports the error.
                    self.stream_error = true;
                    return;
                }
            }
        }
    }

    fn get_char(&mut self) -> u8 {
        if self.in_buf_left == 0 {
            self.fill_in_buf();
            if self.in_buf_left == 0 {
                // Past the end: alternate 0xFF and 0xD9, an endless stream of EOI markers.
                self.tem_flag = !self.tem_flag;
                return if self.tem_flag != 0 { 0xFF } else { 0xD9 };
            }
        }
        self.in_buf_left -= 1;
        let c = self.in_buf[usize::from(self.in_buf_ofs)];
        self.in_buf_ofs = self.in_buf_ofs.wrapping_add(1);
        c
    }

    fn stuff_char(&mut self, c: u8) {
        self.in_buf_ofs = self.in_buf_ofs.wrapping_sub(1);
        self.in_buf[usize::from(self.in_buf_ofs)] = c;
        self.in_buf_left = self.in_buf_left.wrapping_add(1);
    }

    /// A byte of entropy-coded data; with `ff_check`, a marker after 0xFF is put back.
    fn get_octet(&mut self, ff_check: bool) -> u8 {
        let c = self.get_char();
        if ff_check && c == 0xFF {
            let n = self.get_char();
            if n != 0 {
                self.stuff_char(n);
                self.stuff_char(0xFF);
            }
        }
        c
    }

    fn get_bits(&mut self, mut num_bits: u8, ff_check: bool) -> u16 {
        let original = num_bits;
        let mut ret = self.bit_buf;
        if num_bits > 8 {
            num_bits -= 8;
            self.bit_buf = shl16(self.bit_buf, self.bits_left);
            self.bit_buf |= u16::from(self.get_octet(ff_check));
            self.bit_buf = shl16(self.bit_buf, 8 - self.bits_left);
            ret = (ret & 0xFF00) | (self.bit_buf >> 8);
        }
        if self.bits_left < num_bits {
            self.bit_buf = shl16(self.bit_buf, self.bits_left);
            self.bit_buf |= u16::from(self.get_octet(ff_check));
            self.bit_buf = shl16(self.bit_buf, num_bits - self.bits_left);
            self.bits_left = 8 - (num_bits - self.bits_left);
        } else {
            self.bits_left -= num_bits;
            self.bit_buf = shl16(self.bit_buf, num_bits);
        }
        (u32::from(ret) >> (16 - u32::from(original))) as u16
    }

    fn get_bits1(&mut self, num_bits: u8) -> u16 {
        self.get_bits(num_bits, false)
    }

    fn get_bits2(&mut self, num_bits: u8) -> u16 {
        self.get_bits(num_bits, true)
    }

    fn get_byte(&mut self) -> u8 {
        self.get_bits1(8) as u8
    }

    fn get_bit(&mut self) -> u16 {
        let ret = u16::from(self.bit_buf & 0x8000 != 0);
        if self.bits_left == 0 {
            self.bit_buf |= u16::from(self.get_octet(true));
            self.bits_left += 8;
        }
        self.bits_left -= 1;
        self.bit_buf = shl16(self.bit_buf, 1);
        ret
    }

    // ---- Huffman tables ----------------------------------------------------------------------

    fn huff_decode(&mut self, table: usize) -> u8 {
        let mut i = 0usize;
        let mut code = self.get_bit();
        loop {
            if i == 16 {
                return 0;
            }
            let max_code = self.huff[table].max_code[i];
            if code <= max_code && max_code != 0xFFFF {
                break;
            }
            i += 1;
            code = shl16(code, 1) | self.get_bit();
        }
        let base = self.huff[table].val_ptr[i];
        let j = (i32::from(base) + i32::from(code) - i32::from(self.huff[table].min_code[i])) as u8;
        self.huff_val[table][usize::from(j)]
    }

    fn huff_create(&mut self, bits: &[u8; 16], table: usize) {
        let (mut j, mut code) = (0u8, 0u16);
        let huff = &mut self.huff[table];
        for (i, &num) in bits.iter().enumerate() {
            if num == 0 {
                huff.min_code[i] = 0x0000;
                huff.max_code[i] = 0xFFFF;
                huff.val_ptr[i] = 0;
            } else {
                huff.min_code[i] = code;
                huff.max_code[i] = (i32::from(code) + i32::from(num) - 1) as u16;
                huff.val_ptr[i] = j;
                j = j.wrapping_add(num);
                code = code.wrapping_add(u16::from(num));
            }
            code = shl16(code, 1);
        }
    }

    // ---- Markers -----------------------------------------------------------------------------

    /// Errors of DHT, DQT and DRI segments are ignored by picojpeg's marker loop; they are
    /// returned here only to stop reading the segment.
    fn read_dht_marker(&mut self) -> Result<(), ()> {
        let mut left = self.get_bits1(16);
        if left < 2 {
            return Err(());
        }
        left -= 2;
        while left != 0 {
            let index = self.get_byte();
            if (index & 0xF) > 1 || (index & 0xF0) > 0x10 {
                return Err(());
            }
            let table = usize::from(((index >> 3) & 2) + (index & 1));
            self.valid_huff_tables |= 1 << table;
            let mut bits = [0u8; 16];
            let mut count = 0u16;
            for slot in &mut bits {
                *slot = self.get_byte();
                count += u16::from(*slot);
            }
            let max_codes = if table < 2 { 12 } else { 255 };
            if count > max_codes {
                return Err(());
            }
            for i in 0..usize::from(count) {
                self.huff_val[table][i] = self.get_byte();
            }
            let total = 1 + 16 + count;
            if left < total {
                return Err(());
            }
            left -= total;
            self.huff_create(&bits, table);
        }
        Ok(())
    }

    fn read_dqt_marker(&mut self) -> Result<(), ()> {
        let mut left = self.get_bits1(16);
        if left < 2 {
            return Err(());
        }
        left -= 2;
        while left != 0 {
            let n = self.get_byte();
            let precision = n >> 4;
            let n = n & 0x0F;
            if n > 1 {
                return Err(());
            }
            self.valid_quant_tables |= if n != 0 { 2 } else { 1 };
            let table = usize::from(n);
            for i in 0..64 {
                let mut value = self.get_bits1(8);
                if precision != 0 {
                    value = (u32::from(value) << 8).wrapping_add(u32::from(self.get_bits1(8))) as u16;
                }
                self.quant[table][i] = value as i16;
            }
            for (value, factor) in self.quant[table].iter_mut().zip(WINOGRAD_QUANT) {
                let x = i32::from(*value) * i32::from(factor);
                *value = ((x + 4) >> 3) as i16;
            }
            let total = 65 + if precision != 0 { 64 } else { 0 };
            if left < total {
                return Err(());
            }
            left -= total;
        }
        Ok(())
    }

    fn read_sof_marker(&mut self) -> Result<(), JpegError> {
        let left = self.get_bits1(16);
        if self.get_bits1(8) != 8 {
            return Err(JpegError::BadPrecision);
        }
        self.image_y = self.get_bits1(16);
        if self.image_y == 0 || self.image_y > MAX_HEIGHT {
            return Err(JpegError::BadHeight);
        }
        self.image_x = self.get_bits1(16);
        if self.image_x == 0 || self.image_x > MAX_WIDTH {
            return Err(JpegError::BadWidth);
        }
        self.comps_in_frame = self.get_byte();
        if self.comps_in_frame > 3 {
            return Err(JpegError::TooManyComponents);
        }
        if u32::from(left) != u32::from(self.comps_in_frame) * 3 + 8 {
            return Err(JpegError::BadSofLength);
        }
        for i in 0..usize::from(self.comps_in_frame) {
            self.comp_ident[i] = self.get_byte();
            self.comp_h_samp[i] = self.get_bits1(4) as u8;
            self.comp_v_samp[i] = self.get_bits1(4) as u8;
            self.comp_quant[i] = self.get_byte();
            if self.comp_quant[i] > 1 {
                return Err(JpegError::UnsupportedQuantTable);
            }
        }
        Ok(())
    }

    fn skip_variable_marker(&mut self) -> Result<(), ()> {
        let left = self.get_bits1(16);
        if left < 2 {
            return Err(());
        }
        for _ in 0..left - 2 {
            self.get_bits1(8);
        }
        Ok(())
    }

    fn read_dri_marker(&mut self) -> Result<(), ()> {
        if self.get_bits1(16) != 4 {
            return Err(());
        }
        self.restart_interval = self.get_bits1(16);
        Ok(())
    }

    fn read_sos_marker(&mut self) -> Result<(), JpegError> {
        let mut left = self.get_bits1(16);
        self.comps_in_scan = self.get_byte();
        left = left.wrapping_sub(3);
        if u32::from(left) != u32::from(self.comps_in_scan) * 2 + 3
            || self.comps_in_scan < 1
            || self.comps_in_scan > MAX_COMPS_IN_SCAN
        {
            return Err(JpegError::BadSosLength);
        }
        for i in 0..usize::from(self.comps_in_scan) {
            let cc = self.get_byte();
            let c = self.get_byte();
            left = left.wrapping_sub(2);
            let ci = (0..self.comps_in_frame)
                .find(|&ci| self.comp_ident[usize::from(ci)] == cc)
                .ok_or(JpegError::BadSosCompId)?;
            self.comp_list[i] = ci;
            self.comp_dc_tab[usize::from(ci)] = (c >> 4) & 15;
            self.comp_ac_tab[usize::from(ci)] = c & 15;
        }
        // Spectral selection and successive approximation: meaningless for baseline.
        self.get_bits1(8);
        self.get_bits1(8);
        self.get_bits1(4);
        self.get_bits1(4);
        left = left.wrapping_sub(3);
        while left != 0 {
            self.get_bits1(8);
            left -= 1;
        }
        Ok(())
    }

    fn next_marker(&mut self) -> u8 {
        loop {
            while self.get_byte() != 0xFF {}
            let mut c = self.get_byte();
            while c == 0xFF {
                c = self.get_byte();
            }
            if c != 0 {
                return c;
            }
        }
    }

    /// Reads markers up to a frame, image or scan marker and returns it.
    fn process_markers(&mut self) -> Result<u8, JpegError> {
        loop {
            let c = self.next_marker();
            match c {
                M_SOF0..=M_SOF3 | M_SOF5..=M_SOF7 | M_SOF9..=M_SOF11 | M_SOF13..=M_SOF15 | M_SOI | M_EOI | M_SOS => {
                    return Ok(c);
                }
                M_DHT => {
                    let _ = self.read_dht_marker();
                }
                M_DAC => return Err(JpegError::NoArithmeticSupport),
                M_DQT => {
                    let _ = self.read_dqt_marker();
                }
                M_DRI => {
                    let _ = self.read_dri_marker();
                }
                M_JPG | M_RST0..=M_RST7 | M_TEM => return Err(JpegError::UnexpectedMarker),
                _ => {
                    let _ = self.skip_variable_marker();
                }
            }
        }
    }

    fn locate_soi_marker(&mut self) -> Result<(), JpegError> {
        let mut last = self.get_byte();
        let mut this = self.get_byte();
        if last == 0xFF && this == M_SOI {
            return Ok(());
        }
        let mut bytes_left: u16 = 4096;
        loop {
            bytes_left -= 1;
            if bytes_left == 0 {
                return Err(JpegError::NotJpeg);
            }
            last = this;
            this = self.get_byte();
            if last == 0xFF {
                if this == M_SOI {
                    break;
                } else if this == M_EOI {
                    return Err(JpegError::NotJpeg);
                }
            }
        }
        // The byte after the marker must start the next marker.
        if (self.bit_buf >> 8) & 0xFF != 0xFF {
            return Err(JpegError::NotJpeg);
        }
        Ok(())
    }

    fn locate_sof_marker(&mut self) -> Result<(), JpegError> {
        self.locate_soi_marker()?;
        match self.process_markers()? {
            M_SOF2 => Err(JpegError::UnsupportedMode),
            M_SOF0 => self.read_sof_marker(),
            M_SOF9 => Err(JpegError::NoArithmeticSupport),
            _ => Err(JpegError::UnsupportedMarker),
        }
    }

    fn fix_in_buffer(&mut self) {
        // Put back the bytes the bit buffer pulled in while markers were scanned.
        if self.bits_left > 0 {
            self.stuff_char(self.bit_buf as u8);
        }
        self.stuff_char((self.bit_buf >> 8) as u8);
        self.bits_left = 8;
        self.get_bits2(8);
        self.get_bits2(8);
    }

    fn process_restart(&mut self) -> Result<(), JpegError> {
        // Scan a little for the marker, but not too far.
        let mut i: u16 = 1536;
        while i > 0 {
            if self.get_char() == 0xFF {
                break;
            }
            i -= 1;
        }
        if i == 0 {
            return Err(JpegError::BadRestartMarker);
        }
        let mut c = 0u8;
        while i > 0 {
            c = self.get_char();
            if c != 0xFF {
                break;
            }
            i -= 1;
        }
        if i == 0 || u16::from(c) != self.next_restart_num + u16::from(M_RST0) {
            return Err(JpegError::BadRestartMarker);
        }
        self.last_dc = [0; 3];
        self.restarts_left = self.restart_interval;
        self.next_restart_num = (self.next_restart_num + 1) & 7;
        self.bits_left = 8;
        self.get_bits2(8);
        self.get_bits2(8);
        Ok(())
    }

    fn init_scan(&mut self) -> Result<(), JpegError> {
        match self.process_markers()? {
            M_EOI => return Err(JpegError::UnexpectedMarker),
            M_SOS => self.read_sos_marker()?,
            _ => return Err(JpegError::UnexpectedMarker),
        }
        for i in 0..usize::from(self.comps_in_scan) {
            let component = usize::from(self.comp_list[i]);
            let dc = u32::from(self.comp_dc_tab[component]);
            let ac = u32::from(self.comp_ac_tab[component]) + 2;
            let valid = u32::from(self.valid_huff_tables);
            if valid & (1 << dc) == 0 || valid & (1 << ac) == 0 {
                return Err(JpegError::UndefinedHuffTable);
            }
        }
        for i in 0..usize::from(self.comps_in_scan) {
            let mask = if self.comp_quant[usize::from(self.comp_list[i])] != 0 { 2 } else { 1 };
            if self.valid_quant_tables & mask == 0 {
                return Err(JpegError::UndefinedQuantTable);
            }
        }
        self.last_dc = [0; 3];
        if self.restart_interval != 0 {
            self.restarts_left = self.restart_interval;
            self.next_restart_num = 0;
        }
        self.fix_in_buffer();
        Ok(())
    }

    fn init_frame(&mut self) -> Result<(), JpegError> {
        let (h, v) = (self.comp_h_samp, self.comp_v_samp);
        let (scan_type, blocks, org, mcu_x, mcu_y): (ScanType, u8, &[u8], u8, u8) = match self.comps_in_frame {
            1 if h[0] == 1 && v[0] == 1 => (ScanType::Grayscale, 1, &[0], 8, 8),
            1 => return Err(JpegError::UnsupportedSampFactors),
            3 if h[1] != 1 || v[1] != 1 || h[2] != 1 || v[2] != 1 => {
                return Err(JpegError::UnsupportedSampFactors);
            }
            3 => match (h[0], v[0]) {
                (1, 1) => (ScanType::YH1V1, 3, &[0, 1, 2], 8, 8),
                (1, 2) => (ScanType::YH1V2, 4, &[0, 0, 1, 2], 8, 16),
                (2, 1) => (ScanType::YH2V1, 4, &[0, 0, 1, 2], 16, 8),
                (2, 2) => (ScanType::YH2V2, 6, &[0, 0, 0, 0, 1, 2], 16, 16),
                _ => return Err(JpegError::UnsupportedSampFactors),
            },
            _ => return Err(JpegError::UnsupportedColorspace),
        };
        self.scan_type = scan_type;
        self.max_blocks_per_mcu = blocks;
        self.mcu_org[..org.len()].copy_from_slice(org);
        self.max_mcu_x = mcu_x;
        self.max_mcu_y = mcu_y;
        let shift = |size: u8| if size == 8 { 3 } else { 4 };
        self.mcus_per_row = (self.image_x + u16::from(mcu_x - 1)) >> shift(mcu_x);
        self.mcus_per_col = (self.image_y + u16::from(mcu_y - 1)) >> shift(mcu_y);
        self.remaining_x = self.mcus_per_row;
        self.remaining_y = self.mcus_per_col;
        Ok(())
    }

    // ---- Blocks ------------------------------------------------------------------------------

    fn idct_rows(&mut self) {
        for row in self.coeff.as_chunks_mut::<8>().0 {
            if row[1..].iter().all(|&value| value == 0) {
                let dc = row[0];
                row[1..].fill(dc);
                continue;
            }
            let p: [i32; 8] = std::array::from_fn(|i| i32::from(row[i]));
            let out = idct_1d(p);
            for (cell, value) in row.iter_mut().zip(out) {
                *cell = value as i16;
            }
        }
    }

    fn idct_cols(&mut self) {
        for column in 0..8 {
            let p: [i32; 8] = std::array::from_fn(|i| i32::from(self.coeff[column + i * 8]));
            if p[1..].iter().all(|&value| value == 0) {
                let c = i16::from(clamp(descale(p[0])));
                for i in 0..8 {
                    self.coeff[column + i * 8] = c;
                }
                continue;
            }
            let out = idct_1d(p);
            for (i, value) in out.into_iter().enumerate() {
                self.coeff[column + i * 8] = i16::from(clamp(descale(value)));
            }
        }
    }

    fn transform_block_grayscale(&mut self, block: u8) {
        if self.mcu_org[usize::from(block)] != 0 {
            return;
        }
        self.idct_rows();
        self.idct_cols();
        let offset = match self.scan_type {
            ScanType::Grayscale | ScanType::YH1V1 => 0,
            ScanType::YH1V2 => {
                if block == 0 {
                    0
                } else {
                    128
                }
            }
            ScanType::YH2V1 => {
                if block == 0 {
                    0
                } else {
                    64
                }
            }
            ScanType::YH2V2 => [0, 64, 128, 192][usize::from(block)],
        };
        for (out, value) in self.mcu[offset..offset + 64].iter_mut().zip(self.coeff) {
            *out = value as u8;
        }
    }

    fn decode_next_mcu(&mut self) -> Result<(), JpegError> {
        if self.restart_interval != 0 {
            if self.restarts_left == 0 {
                self.process_restart()?;
            }
            self.restarts_left = self.restarts_left.wrapping_sub(1);
        }

        for block in 0..self.max_blocks_per_mcu {
            let component = usize::from(self.mcu_org[usize::from(block)]);
            let quant = usize::from(self.comp_quant[component] != 0);
            let dc_table = usize::from(self.comp_dc_tab[component] != 0);

            let s = self.huff_decode(dc_table);
            let extra = s & 0xF;
            let r = if extra != 0 { self.get_bits2(extra) } else { 0 };
            let mut dc = huff_extend(r, s) as u16;
            dc = (i32::from(dc) + i32::from(self.last_dc[component])) as u16;
            self.last_dc[component] = dc as i16;
            self.coeff[0] = (i32::from(dc) * i32::from(self.quant[quant][0])) as i16;

            let ac_table = if self.comp_ac_tab[component] != 0 { 3 } else { 2 };
            let mut k: u8 = 1;
            if component != 0 {
                // Grayscale only: chroma is parsed to advance the bit stream, nothing more.
                while k < 64 {
                    let s = self.huff_decode(ac_table);
                    let extra = s & 0xF;
                    if extra != 0 {
                        self.get_bits2(extra);
                    }
                    let (r, s) = (s >> 4, s & 15);
                    if s != 0 {
                        if r != 0 {
                            if k + r > 63 {
                                return Err(JpegError::DecodeError);
                            }
                            k += r;
                        }
                    } else if r == 15 {
                        if k + 16 > 64 {
                            return Err(JpegError::DecodeError);
                        }
                        k += 15;
                    } else {
                        break;
                    }
                    k += 1;
                }
                continue;
            }

            while k < 64 {
                let s = self.huff_decode(ac_table);
                let extra = s & 0xF;
                let extra_bits = if extra != 0 { self.get_bits2(extra) } else { 0 };
                let (mut r, s) = (s >> 4, s & 15);
                if s != 0 {
                    if r != 0 {
                        if k + r > 63 {
                            return Err(JpegError::DecodeError);
                        }
                        while r != 0 {
                            self.coeff[usize::from(ZAG[usize::from(k)])] = 0;
                            k += 1;
                            r -= 1;
                        }
                    }
                    let ac = huff_extend(extra_bits, s);
                    let index = usize::from(ZAG[usize::from(k)]);
                    self.coeff[index] = (i32::from(ac) * i32::from(self.quant[quant][usize::from(k)])) as i16;
                } else if r == 15 {
                    if k + 16 > 64 {
                        return Err(JpegError::DecodeError);
                    }
                    for _ in 0..16 {
                        self.coeff[usize::from(ZAG[usize::from(k)])] = 0;
                        k += 1;
                    }
                    k -= 1;
                } else {
                    break;
                }
                k += 1;
            }
            while k < 64 {
                self.coeff[usize::from(ZAG[usize::from(k)])] = 0;
                k += 1;
            }
            self.transform_block_grayscale(block);
        }
        Ok(())
    }
}

/// The luma of a baseline JPEG row by row, top first, for the [`crate::Pipeline`]: one row of
/// MCUs at a time ([`jpeg_decoder_bytes`]).
pub struct JpegRows<R> {
    decoder: JpegDecoder<R>,
    info: ImageInfo,
    rows: Vec<u8>,
    /// The next row of MCUs to decode, and the rows of the last one not taken yet.
    mcu_y: usize,
    row: usize,
    rows_left: usize,
    rows_given: usize,
}

impl<R: Read> JpegRows<R> {
    /// The rows of the image `decoder` read the header of. The decoder and the pipeline of
    /// `config` must fit its budget, or [`ConvertError::TooLarge`] before the row of MCUs is
    /// allocated; a row that cannot be allocated is [`ConvertError::OutOfMemory`].
    pub fn new(decoder: JpegDecoder<R>, config: &ConvertConfig) -> Result<Self, ConvertError> {
        let info = decoder.info();
        config.check_budget(u32::from(info.width), u32::from(info.height), jpeg_decoder_bytes(&info))?;
        let len = usize::from(info.width) * usize::from(info.mcu_height);
        let mut rows = Vec::new();
        rows.try_reserve_exact(len).map_err(|_| ConvertError::OutOfMemory)?;
        rows.resize(len, 0);
        Ok(Self { decoder, info, rows, mcu_y: 0, row: 0, rows_left: 0, rows_given: 0 })
    }

    fn decode_mcu_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        decode_mcu_row(&mut self.decoder, &mut self.rows, should_abort)?;
        let mcu_height = usize::from(self.info.mcu_height);
        self.rows_left = mcu_height.min(usize::from(self.info.height).saturating_sub(self.mcu_y * mcu_height));
        self.row = 0;
        self.mcu_y += 1;
        Ok(())
    }
}

/// The memory of [`JpegRows`] for an image: the decoder and one row of MCUs of luma.
pub(crate) fn jpeg_decoder_bytes(info: &ImageInfo) -> usize {
    std::mem::size_of::<JpegDecoder<std::io::Empty>>() + usize::from(info.width) * usize::from(info.mcu_height)
}

/// Decodes the next row of MCUs into `rows` (the image width by the MCU height), polling
/// `should_abort` before it and every four MCUs.
fn decode_mcu_row<R: Read>(
    decoder: &mut JpegDecoder<R>,
    rows: &mut [u8],
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let info = decoder.info();
    let width = usize::from(info.width);
    let (mcu_width, mcu_height) = (usize::from(info.mcu_width), usize::from(info.mcu_height));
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
                // picojpeg keeps the blocks of an MCU at 64 bytes across and 128 down, whatever
                // the sampling. The C++ converter numbers them row by row instead, which puts the
                // lower block of a 4:4:0 MCU at 64, an unused block: black lower halves of every
                // MCU row (fixed here, owner's decision 2026-12-12).
                let block = (block_y / 8) * 128 + (block_x / 8) * 64;
                rows[block_y * width + x] = luma[block + (block_y % 8) * 8 + block_x % 8];
            }
        }
        if mcu_x & 3 == 3 && should_abort() {
            return Err(ConvertError::Aborted);
        }
    }
    Ok(())
}

impl<R: Read> RowSource for JpegRows<R> {
    fn info(&self) -> SourceInfo {
        SourceInfo { width: u32::from(self.info.width), height: u32::from(self.info.height) }
    }

    fn next_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        if self.rows_given >= usize::from(self.info.height) {
            return Err(ConvertError::InvalidData);
        }
        self.rows_given += 1;
        if self.rows_left == 0 {
            self.decode_mcu_row(should_abort)?;
        }
        let width = usize::from(self.info.width);
        let row = self.row;
        self.row += 1;
        self.rows_left -= 1;
        Ok(&self.rows[row * width..][..width])
    }
}

/// The 8-point Winograd IDCT of picojpeg, rows and columns alike. Inputs are `int16` values;
/// every intermediate is stored in an `int16`, so it wraps there. The outputs are the `int`
/// sums before the final store: rows store them as `int16`, columns descale them first.
fn idct_1d(p: [i32; 8]) -> [i32; 8] {
    let s = |value: i32| i32::from(value as i16);
    let m = |value: i32, k: i32| i32::from(imul(value as i16, k));
    let (src4, src7) = (p[5], p[3]);
    let x4 = s(src4 - src7);
    let x7 = s(src4 + src7);
    let (src5, src6) = (p[1], p[7]);
    let x5 = s(src5 + src6);
    let x6 = s(src5 - src6);
    let tmp1 = m(x4 - x6, 196);
    let stg26 = s(m(x6, 277) - tmp1);
    let x24 = s(tmp1 - m(x4, 669));
    let x15 = s(x5 - x7);
    let x17 = s(x5 + x7);
    let tmp2 = s(stg26 - x17);
    let tmp3 = s(m(x15, 362) - tmp2);
    let x44 = s(tmp3 + x24);
    let (src0, src1) = (p[0], p[4]);
    let x30 = s(src0 + src1);
    let x31 = s(src0 - src1);
    let (src2, src3) = (p[2], p[6]);
    let x12 = s(src2 - src3);
    let x13 = s(src2 + src3);
    let x32 = s(m(x12, 362) - x13);
    let x40 = s(x30 + x13);
    let x43 = s(x30 - x13);
    let x41 = s(x31 + x32);
    let x42 = s(x31 - x32);
    [x40 + x17, x41 + tmp2, x42 + tmp3, x43 - x44, x43 + x44, x42 - tmp3, x41 - tmp2, x40 - x17]
}
