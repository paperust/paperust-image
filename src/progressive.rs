//! Progressive JPEG, luma only, one band of block rows at a time: a port of `ProgressiveJpeg.cpp`
//! of the C++ firmware.
//!
//! A progressive file spreads every block over several scans. Instead of keeping all the
//! coefficients, the decoder first indexes the scans (where each one's entropy data starts and
//! ends), then keeps a cursor in every scan that covers luma and, band by band, advances all of
//! them over the blocks of that band, so only one band of coefficients is in memory. The file is
//! read at random, through a 512-byte window; its size does not matter (C++ refused files over
//! 512 KiB, which real covers are).

use std::io::{Read, Seek, SeekFrom};

use crate::budget::MemoryBudget;
use crate::convert::{ConvertConfig, ConvertError};
use crate::pipeline::{RowSource, SourceInfo};

/// Why a progressive JPEG cannot be decoded (`ProgressiveJpeg::Result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressiveError {
    Unsupported,
    InvalidData,
    Io,
    Aborted,
    /// The band callback asked to stop.
    Stopped,
    /// The decoder of the image would not fit the budget it was given.
    TooLarge,
    /// A buffer within the budget could not be allocated (a fragmented heap).
    OutOfMemory,
}

type Outcome<T = ()> = Result<T, ProgressiveError>;

/// Receives decoded luma: `(y, pixels, width, rows, stride)`, row `r` of the band being
/// `pixels[r * stride..][..width]`; `false` stops decoding.
pub type BandSink<'a> = dyn FnMut(u16, &[u8], u16, u16, u16) -> bool + 'a;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComponentInfo {
    pub id: u8,
    pub horizontal: u8,
    pub vertical: u8,
    pub quantizer: u8,
}

/// The frame of a progressive JPEG, as [`probe`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressiveInfo {
    pub width: u16,
    pub height: u16,
    pub component_count: u8,
    pub max_horizontal: u8,
    pub max_vertical: u8,
    pub components: [ComponentInfo; 3],
}

impl Default for ProgressiveInfo {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            component_count: 0,
            max_horizontal: 1,
            max_vertical: 1,
            components: [ComponentInfo::default(); 3],
        }
    }
}

const MAX_COMPONENTS: usize = 3;
/// Scans that cover luma; more is refused as unsupported.
const MAX_LUMA_SCANS: usize = 32;
/// Huffman tables kept at once; a slot is reused once nothing refers to it.
const TABLE_POOL: usize = 16;
/// Tables that get a lookup table for codes of up to 8 bits.
const MAX_LOOKAHEADS: usize = 6;
const INPUT_BUFFER: usize = 512;
/// Largest file decoded: the decoder reads it at random, scan by scan, at 32-bit positions.
/// Memory does not depend on it.
const MAX_FILE_BYTES: u64 = u32::MAX as u64;

#[rustfmt::skip]
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48,
    41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23,
    30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// cos(k pi / 16) * 512 for k in 0..32.
#[rustfmt::skip]
const COS16: [i16; 32] = [
    512, 502, 473, 426, 362, 284, 196, 100, 0, -100, -196, -284, -362, -426, -473, -502,
    -512, -502, -473, -426, -362, -284, -196, -100, 0, 100, 196, 284, 362, 426, 473, 502,
];

fn is_start_of_frame(marker: i32) -> bool {
    matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF)
}

/// The file through a window of 512 bytes. `at` returns -1 past the end or after a failure,
/// as the C++ reader does, and remembers why.
struct Source<'a, R> {
    input: &'a mut R,
    should_abort: &'a mut dyn FnMut() -> bool,
    win: &'a mut Window,
}

/// What [`Source`] keeps between the calls of a decoder: the file size, the window and the
/// first failure.
struct Window {
    size: u32,
    failure: Option<ProgressiveError>,
    buffer: [u8; INPUT_BUFFER],
    start: u32,
    length: u16,
    /// Where the input stands, when known: a window that follows the last one is read without
    /// a seek, which would throw away the buffer of a `BufReader`.
    input_at: Option<u32>,
}

impl Window {
    fn new(size: u32) -> Self {
        Self { size, failure: None, buffer: [0; INPUT_BUFFER], start: 0, length: 0, input_at: None }
    }
}

impl<R: Read + Seek> Source<'_, R> {
    fn poll(&mut self) -> bool {
        if self.win.failure.is_some() {
            return false;
        }
        if (self.should_abort)() {
            self.win.failure = Some(ProgressiveError::Aborted);
        }
        self.win.failure.is_none()
    }

    fn at(&mut self, pos: u32) -> i32 {
        if self.win.failure.is_some() || pos >= self.win.size {
            return -1;
        }
        if pos.wrapping_sub(self.win.start) >= u32::from(self.win.length) {
            if !self.poll() {
                return -1;
            }
            let requested = (INPUT_BUFFER as u32).min(self.win.size - pos) as usize;
            let seek = match self.win.input_at {
                Some(at) if at == pos => Ok(()),
                _ => self.input.seek(SeekFrom::Start(u64::from(pos))).map(|_| ()),
            };
            let read = seek.and_then(|()| self.input.read_exact(&mut self.win.buffer[..requested]));
            if read.is_err() {
                self.win.failure = Some(ProgressiveError::Io);
                self.win.input_at = None;
                return -1;
            }
            self.win.start = pos;
            self.win.length = requested as u16;
            self.win.input_at = Some(pos + requested as u32);
        }
        i32::from(self.win.buffer[(pos - self.win.start) as usize])
    }

    fn word(&mut self, pos: u32) -> i32 {
        let high = self.at(pos);
        let low = self.at(pos.wrapping_add(1));
        if high < 0 || low < 0 { -1 } else { (high << 8) | low }
    }

    /// The error of a failed read, or damage when the file simply ended.
    fn input_failure(&self) -> ProgressiveError {
        self.win.failure.unwrap_or(ProgressiveError::InvalidData)
    }
}

#[derive(Clone, Copy)]
struct HuffmanTable {
    count: [u8; 17],
    first_code: [u16; 17],
    first_symbol: [u16; 17],
    lookahead: Option<usize>,
    symbol_count: u16,
    symbols: [u8; 256],
}

impl Default for HuffmanTable {
    fn default() -> Self {
        Self {
            count: [0; 17],
            first_code: [0; 17],
            first_symbol: [0; 17],
            lookahead: None,
            symbol_count: 0,
            symbols: [0; 256],
        }
    }
}

impl HuffmanTable {
    fn build(&mut self, counts: &[u8; 16]) -> bool {
        let (mut code, mut offset) = (0u32, 0u16);
        for length in 1..=16usize {
            let n = counts[length - 1];
            if code + u32::from(n) >= 1 << length {
                return false;
            }
            self.count[length] = n;
            self.first_code[length] = code as u16;
            self.first_symbol[length] = offset;
            code = (code + u32::from(n)) << 1;
            offset += u16::from(n);
        }
        self.symbol_count = offset;
        offset > 0 && offset <= 256
    }

    fn build_lookahead(&self, entries: &mut [u16; 256]) {
        entries.fill(0);
        for length in 1..=8usize {
            for i in 0..u16::from(self.count[length]) {
                let code = u32::from(self.first_code[length] + i);
                let symbol = self.symbols[usize::from(self.first_symbol[length] + i)];
                let value = ((length as u16) << 8) | u16::from(symbol);
                let first = code << (8 - length);
                for k in 0..(1u32 << (8 - length)) {
                    entries[(first + k) as usize] = value;
                }
            }
        }
    }

    fn same_as(&self, other: &HuffmanTable) -> bool {
        let count = usize::from(self.symbol_count);
        self.symbol_count == other.symbol_count
            && self.count == other.count
            && self.symbols[..count.min(256)] == other.symbols[..count.min(256)]
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Component {
    id: u8,
    h: u8,
    v: u8,
    quantizer: u8,
}

#[derive(Debug, Clone, Copy, Default)]
struct Scan {
    data_start: u32,
    data_end: u32,
    restart_interval: u16,
    comp_count: u8,
    comp: [u8; MAX_COMPONENTS],
    dc_table: [u8; MAX_COMPONENTS],
    ac_table: u8,
    ss: u8,
    se: u8,
    ah: u8,
    al: u8,
}

#[derive(Debug, Clone, Copy, Default)]
struct Cursor {
    pos: u32,
    bits: u32,
    bit_count: u8,
    marker_hit: bool,
    failed: bool,
    restart_index: u8,
    units_remaining: u32,
    units_to_restart: u16,
    eobrun: u32,
    predictor: [i32; MAX_COMPONENTS],
}

/// Everything known about the file after the headers: tables, scans and their cursors.
struct Tables {
    width: u16,
    height: u16,
    comp_count: u8,
    max_h: u8,
    max_v: u8,
    comps: [Component; MAX_COMPONENTS],
    quant: [[u16; 64]; 4],
    quant_present: [bool; 4],
    quant_used: [bool; 4],
    /// Successive approximation bit reached by every coefficient of every component; -1 for
    /// none yet.
    approximation: [[i8; 64]; MAX_COMPONENTS],
    adobe_transform: i32,
    /// This and `lookaheads` in blocks of their own: built inside `Tables`, their 9 KB would be on
    /// the stack first.
    pool: Box<[HuffmanTable]>,
    pool_used: u8,
    lookaheads: Box<[[u16; 256]]>,
    lookaheads_used: u8,
    current: [[i8; 4]; 2],
    scans: [Scan; MAX_LUMA_SCANS],
    scan_count: u8,
    restart_interval: u16,
    frame_seen: bool,
    basis: [[i16; 8]; 8],
}

impl Tables {
    fn new() -> Box<Self> {
        Box::new(Self {
            width: 0,
            height: 0,
            comp_count: 0,
            max_h: 1,
            max_v: 1,
            comps: [Component::default(); MAX_COMPONENTS],
            quant: [[0; 64]; 4],
            quant_present: [false; 4],
            quant_used: [false; 4],
            approximation: [[-1; 64]; MAX_COMPONENTS],
            adobe_transform: -1,
            pool: vec![HuffmanTable::default(); TABLE_POOL].into_boxed_slice(),
            pool_used: 0,
            lookaheads: vec![[0; 256]; MAX_LOOKAHEADS].into_boxed_slice(),
            lookaheads_used: 0,
            current: [[-1; 4]; 2],
            scans: [Scan::default(); MAX_LUMA_SCANS],
            scan_count: 0,
            restart_interval: 0,
            frame_seen: false,
            basis: [[0; 8]; 8],
        })
    }

    fn table_referenced(&self, index: u8) -> bool {
        if self.current.iter().flatten().any(|&table| table == index as i8) {
            return true;
        }
        self.scans[..usize::from(self.scan_count)].iter().any(|scan| {
            if scan.ss == 0 {
                scan.ah == 0 && scan.dc_table[..usize::from(scan.comp_count)].contains(&index)
            } else {
                scan.ac_table == index
            }
        })
    }

    fn free_table_slot(&self) -> Option<usize> {
        if usize::from(self.pool_used) < TABLE_POOL {
            return Some(usize::from(self.pool_used));
        }
        (0..TABLE_POOL as u8).find(|&index| !self.table_referenced(index)).map(usize::from)
    }
}

fn parse_quantizers<R: Read + Seek>(st: &mut Tables, src: &mut Source<R>, mut p: u32, end: u32) -> Outcome {
    while p < end {
        let descriptor = src.at(p);
        p += 1;
        if descriptor < 0 {
            return Err(src.input_failure());
        }
        let precision = (descriptor as u8) >> 4;
        let id = usize::from((descriptor as u8) & 0x0F);
        if precision > 1 || id >= 4 || p + if precision != 0 { 128 } else { 64 } > end {
            return Err(ProgressiveError::InvalidData);
        }
        for &natural in &ZIGZAG {
            let value = if precision != 0 { src.word(p) } else { src.at(p) };
            p += if precision != 0 { 2 } else { 1 };
            if value < 0 {
                return Err(src.input_failure());
            }
            let natural = usize::from(natural);
            if value == 0 || (st.quant_used[id] && i32::from(st.quant[id][natural]) != value) {
                return Err(ProgressiveError::InvalidData);
            }
            st.quant[id][natural] = value as u16;
        }
        st.quant_present[id] = true;
    }
    Ok(())
}

fn parse_huffman_tables<R: Read + Seek>(st: &mut Tables, src: &mut Source<R>, mut p: u32, end: u32) -> Outcome {
    while p < end {
        if p + 17 > end {
            return Err(ProgressiveError::InvalidData);
        }
        let descriptor = src.at(p);
        p += 1;
        if descriptor < 0 {
            return Err(src.input_failure());
        }
        let class = usize::from((descriptor as u8) >> 4);
        let id = usize::from((descriptor as u8) & 0x0F);
        if class > 1 || id >= 4 {
            return Err(ProgressiveError::InvalidData);
        }
        let slot = st.free_table_slot();
        let mut table = HuffmanTable::default();
        let mut counts = [0u8; 16];
        for count in &mut counts {
            let value = src.at(p);
            p += 1;
            if value < 0 {
                return Err(src.input_failure());
            }
            *count = value as u8;
        }
        if !table.build(&counts) || p + u32::from(table.symbol_count) > end {
            return Err(ProgressiveError::InvalidData);
        }
        for i in 0..usize::from(table.symbol_count) {
            let value = src.at(p);
            p += 1;
            if value < 0 {
                return Err(src.input_failure());
            }
            table.symbols[i] = value as u8;
        }
        // As in C++, the table goes into its free slot (and loses that slot's lookahead) even
        // when an identical table elsewhere in the pool is shared instead.
        if let Some(slot) = slot {
            st.pool[slot] = table;
        }
        let index = (0..usize::from(st.pool_used)).find(|&i| Some(i) != slot && st.pool[i].same_as(&table)).or(slot);
        let Some(index) = index else { return Err(ProgressiveError::Unsupported) };
        st.current[class][id] = index as i8;
        if Some(index) == slot && index == usize::from(st.pool_used) {
            st.pool_used += 1;
        }
    }
    Ok(())
}

fn valid_geometry(info: &ProgressiveInfo) -> bool {
    if info.width < 20 || info.height < 20 || (info.component_count != 1 && info.component_count != 3) {
        return false;
    }
    let (mut max_h, mut max_v) = (1, 1);
    for i in 0..usize::from(info.component_count) {
        let c = info.components[i];
        if !(1..=4).contains(&c.horizontal) || !(1..=4).contains(&c.vertical) || c.quantizer > 3 {
            return false;
        }
        if info.components[..i].iter().any(|other| other.id == c.id) {
            return false;
        }
        max_h = max_h.max(c.horizontal);
        max_v = max_v.max(c.vertical);
    }
    info.max_horizontal == max_h
        && info.max_vertical == max_v
        && info.components[0].horizontal == max_h
        && info.components[0].vertical == max_v
        // The band's stride is passed on as a `u16` (`BandSink`).
        && usize::from(geometry_for(info).padded_cols) * 8 <= usize::from(u16::MAX)
}

fn supported_color(info: &ProgressiveInfo, adobe_transform: i32) -> bool {
    if adobe_transform > 1 {
        return false;
    }
    if info.component_count != 3 {
        return true;
    }
    let ids = [info.components[0].id, info.components[1].id, info.components[2].id];
    adobe_transform != 0 && ids != *b"RGB"
}

fn read_frame<R: Read + Seek>(src: &mut Source<R>, mut p: u32, end: u32) -> Outcome<ProgressiveInfo> {
    if end.wrapping_sub(p) < 6 {
        return Err(ProgressiveError::InvalidData);
    }
    let precision = src.at(p);
    let height = src.word(p + 1);
    let width = src.word(p + 3);
    let count = src.at(p + 5);
    if precision < 0 || height < 0 || width < 0 || count < 0 {
        return Err(src.input_failure());
    }
    if precision != 8 || (count != 1 && count != 3) {
        return Err(ProgressiveError::Unsupported);
    }
    if end - p != 6 + 3 * count as u32 {
        return Err(ProgressiveError::InvalidData);
    }
    let mut info = ProgressiveInfo {
        width: width as u16,
        height: height as u16,
        component_count: count as u8,
        ..Default::default()
    };
    p += 6;
    for i in 0..count as usize {
        let (id, sampling, quantizer) = (src.at(p), src.at(p + 1), src.at(p + 2));
        p += 3;
        if id < 0 || sampling < 0 || quantizer < 0 {
            return Err(src.input_failure());
        }
        info.components[i] = ComponentInfo {
            id: id as u8,
            horizontal: (sampling >> 4) as u8,
            vertical: (sampling & 15) as u8,
            quantizer: quantizer as u8,
        };
        if info.components[..i].iter().any(|other| i32::from(other.id) == id) {
            return Err(ProgressiveError::InvalidData);
        }
        info.max_horizontal = info.max_horizontal.max(info.components[i].horizontal);
        info.max_vertical = info.max_vertical.max(info.components[i].vertical);
    }
    if valid_geometry(&info) { Ok(info) } else { Err(ProgressiveError::Unsupported) }
}

fn read_adobe<R: Read + Seek>(src: &mut Source<R>, p: u32, end: u32, transform: &mut i32) -> Outcome {
    if end.wrapping_sub(p) < 5 {
        return Ok(());
    }
    for (i, &expected) in b"Adobe".iter().enumerate() {
        if src.at(p + i as u32) != i32::from(expected) {
            return src.win.failure.map_or(Ok(()), Err);
        }
    }
    if end - p != 12 {
        return Err(ProgressiveError::InvalidData);
    }
    let value = src.at(p + 11);
    if value < 0 {
        return Err(src.input_failure());
    }
    if *transform >= 0 && value != *transform {
        return Err(ProgressiveError::InvalidData);
    }
    *transform = value;
    Ok(())
}

fn parse_frame<R: Read + Seek>(st: &mut Tables, src: &mut Source<R>, p: u32, end: u32) -> Outcome {
    if st.frame_seen {
        return Err(ProgressiveError::InvalidData);
    }
    let info = read_frame(src, p, end)?;
    st.width = info.width;
    st.height = info.height;
    st.comp_count = info.component_count;
    st.max_h = info.max_horizontal;
    st.max_v = info.max_vertical;
    for (comp, c) in st.comps.iter_mut().zip(&info.components).take(usize::from(info.component_count)) {
        *comp = Component { id: c.id, h: c.horizontal, v: c.vertical, quantizer: c.quantizer };
    }
    st.frame_seen = true;
    Ok(())
}

fn parse_scan<R: Read + Seek>(st: &mut Tables, src: &mut Source<R>, mut p: u32, end: u32) -> Outcome {
    if !st.frame_seen {
        return Err(ProgressiveError::InvalidData);
    }
    let n = src.at(p);
    p += 1;
    if n <= 0 || n > MAX_COMPONENTS as i32 || end.wrapping_sub(p) != 2 * n as u32 + 3 {
        return Err(ProgressiveError::InvalidData);
    }
    let n = n as usize;
    let mut scan = Scan { comp_count: n as u8, ..Default::default() };
    let mut has_luma = false;
    let mut ac_id = 0usize;
    let mut dc_ids = [0usize; MAX_COMPONENTS];
    for (k, dc_id) in dc_ids.iter_mut().enumerate().take(n) {
        let selector = src.at(p);
        let tables = src.at(p + 1);
        p += 2;
        let index = (0..usize::from(st.comp_count)).rev().find(|&c| i32::from(st.comps[c].id) == selector);
        let Some(index) = index else { return Err(ProgressiveError::InvalidData) };
        if tables < 0 || (tables >> 4) > 3 || (tables & 15) > 3 {
            return Err(ProgressiveError::InvalidData);
        }
        if scan.comp[..k].contains(&(index as u8)) {
            return Err(ProgressiveError::InvalidData);
        }
        scan.comp[k] = index as u8;
        *dc_id = (tables >> 4) as usize;
        ac_id = (tables & 15) as usize;
        has_luma |= index == 0;
    }
    scan.ss = src.at(p) as u8;
    scan.se = src.at(p + 1) as u8;
    let approx = src.at(p + 2);
    scan.ah = (approx >> 4) as u8;
    scan.al = (approx & 0x0F) as u8;
    let bad_spectrum = if scan.ss == 0 { scan.se != 0 } else { scan.se < scan.ss || scan.se > 63 || n != 1 };
    if bad_spectrum || scan.al > 13 || scan.ah > 13 || (scan.ah != 0 && scan.ah != scan.al + 1) {
        return Err(ProgressiveError::InvalidData);
    }
    for &comp in &scan.comp[..n] {
        let comp = usize::from(comp);
        if !st.quant_present[usize::from(st.comps[comp].quantizer)] || (scan.ss != 0 && st.approximation[comp][0] < 0) {
            return Err(ProgressiveError::InvalidData);
        }
        for coefficient in scan.ss..=scan.se {
            let previous = i32::from(st.approximation[comp][usize::from(coefficient)]);
            if if scan.ah == 0 { previous != -1 } else { previous != i32::from(scan.ah) } {
                return Err(ProgressiveError::InvalidData);
            }
        }
    }

    if scan.ss == 0 {
        if scan.ah == 0 {
            for (slot, &id) in scan.dc_table.iter_mut().zip(&dc_ids).take(n) {
                let table = st.current[0][id];
                if table < 0 {
                    return Err(ProgressiveError::InvalidData);
                }
                *slot = table as u8;
            }
        }
    } else {
        let table = st.current[1][ac_id];
        if table < 0 {
            return Err(ProgressiveError::InvalidData);
        }
        scan.ac_table = table as u8;
        let table = table as usize;
        if st.pool[table].lookahead.is_none() && usize::from(st.lookaheads_used) < MAX_LOOKAHEADS {
            let slot = usize::from(st.lookaheads_used);
            st.pool[table].build_lookahead(&mut st.lookaheads[slot]);
            st.pool[table].lookahead = Some(slot);
            st.lookaheads_used += 1;
        }
    }
    for &comp in &scan.comp[..n] {
        let comp = usize::from(comp);
        st.quant_used[usize::from(st.comps[comp].quantizer)] = true;
        for coefficient in scan.ss..=scan.se {
            st.approximation[comp][usize::from(coefficient)] = scan.al as i8;
        }
    }
    if !has_luma {
        return Ok(());
    }
    if usize::from(st.scan_count) >= MAX_LUMA_SCANS {
        return Err(ProgressiveError::Unsupported);
    }
    scan.restart_interval = st.restart_interval;
    scan.data_start = end;
    st.scans[usize::from(st.scan_count)] = scan;
    st.scan_count += 1;
    Ok(())
}

/// Reads every marker of the file and records the luma scans with the span of their data.
fn index_scans<R: Read + Seek>(st: &mut Tables, src: &mut Source<R>) -> Outcome {
    if src.at(0) != 0xFF || src.at(1) != 0xD8 {
        return Err(src.input_failure());
    }
    let mut p: u32 = 2;
    loop {
        if !src.poll() {
            return Err(src.input_failure());
        }
        let c = src.at(p);
        p = p.wrapping_add(1);
        if c != 0xFF {
            return Err(src.input_failure());
        }
        let mut marker = src.at(p);
        p = p.wrapping_add(1);
        while marker == 0xFF {
            marker = src.at(p);
            p = p.wrapping_add(1);
        }
        if marker < 0 {
            return Err(src.input_failure());
        }
        if marker == 0xD9 {
            return if st.frame_seen && st.scan_count > 0 { Ok(()) } else { Err(ProgressiveError::InvalidData) };
        }
        if marker == 0 || marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            return Err(ProgressiveError::InvalidData);
        }
        let length = src.word(p);
        if length < 2 || p > src.win.size || length as u32 > src.win.size - p {
            return Err(src.input_failure());
        }
        let payload = p + 2;
        let end = p + length as u32;
        let previous_scans = st.scan_count;
        match marker {
            0xDB => parse_quantizers(st, src, payload, end)?,
            0xC4 => parse_huffman_tables(st, src, payload, end)?,
            _ if is_start_of_frame(marker) => {
                if marker == 0xC2 {
                    parse_frame(st, src, payload, end)?;
                } else {
                    return Err(ProgressiveError::Unsupported);
                }
            }
            0xEE => read_adobe(src, payload, end, &mut st.adobe_transform)?,
            0xCC | 0xDC => return Err(ProgressiveError::Unsupported),
            0xDD => {
                if length != 4 {
                    return Err(ProgressiveError::InvalidData);
                }
                let interval = src.word(payload);
                if interval < 0 {
                    return Err(src.input_failure());
                }
                st.restart_interval = interval as u16;
            }
            0xDA => parse_scan(st, src, payload, end)?,
            _ => {}
        }
        if let Some(failure) = src.win.failure {
            return Err(failure);
        }
        p = end;
        if marker != 0xDA {
            continue;
        }
        // Entropy-coded data runs to the next marker that is not a stuffed zero or a restart.
        loop {
            let byte = src.at(p);
            if byte < 0 {
                return Err(src.input_failure());
            }
            if byte != 0xFF {
                p += 1;
                continue;
            }
            let mut next = p + 1;
            let mut code = src.at(next);
            next += 1;
            while code == 0xFF {
                code = src.at(next);
                next += 1;
            }
            if code < 0 {
                return Err(src.input_failure());
            }
            if code == 0 {
                if next != p + 2 {
                    return Err(ProgressiveError::InvalidData);
                }
                p = next;
            } else if (0xD0..=0xD7).contains(&code) {
                p = next;
            } else {
                if st.scan_count != previous_scans {
                    st.scans[usize::from(st.scan_count) - 1].data_end = p;
                }
                break;
            }
        }
    }
}

/// Reads the bits of one scan from its cursor.
struct BitReader<'s, 'a, R> {
    src: &'s mut Source<'a, R>,
    c: &'s mut Cursor,
}

impl<R: Read + Seek> BitReader<'_, '_, R> {
    fn fill(&mut self) {
        while !self.c.marker_hit && self.c.bit_count <= 24 {
            let byte = self.src.at(self.c.pos);
            if byte < 0 {
                self.c.marker_hit = true;
                break;
            }
            if byte == 0xFF {
                if self.src.at(self.c.pos.wrapping_add(1)) != 0 {
                    self.c.marker_hit = true;
                    break;
                }
                self.c.pos += 1;
            }
            self.c.pos += 1;
            self.c.bits |= (byte as u32) << (24 - self.c.bit_count);
            self.c.bit_count += 8;
        }
    }

    fn bits(&mut self, count: u8) -> u32 {
        if count == 0 {
            return 0;
        }
        if self.c.bit_count < count {
            self.fill();
        }
        if self.c.bit_count < count {
            self.c.failed = true;
            return 0;
        }
        let value = self.c.bits >> (32 - u32::from(count));
        self.c.bits = self.c.bits.checked_shl(u32::from(count)).unwrap_or(0);
        self.c.bit_count -= count;
        value
    }

    fn read_bit(&mut self) -> bool {
        self.bits(1) != 0
    }

    fn symbol(&mut self, table: &HuffmanTable, lookaheads: &[[u16; 256]]) -> i32 {
        if self.c.bit_count < 16 {
            self.fill();
        }
        let mut length: u8 = 1;
        if let Some(lookahead) = table.lookahead
            && self.c.bit_count >= 8
        {
            let entry = lookaheads[lookahead][(self.c.bits >> 24) as usize];
            if entry != 0 {
                let len = (entry >> 8) as u8;
                self.c.bits <<= len;
                self.c.bit_count -= len;
                return i32::from(entry & 0xFF);
            }
            length = 9;
        }
        while length <= 16 && length <= self.c.bit_count {
            let code = self.c.bits >> (32 - u32::from(length));
            let first = u32::from(table.first_code[usize::from(length)]);
            let offset = code.wrapping_sub(first);
            if code >= first && offset < u32::from(table.count[usize::from(length)]) {
                self.c.bits = self.c.bits.checked_shl(u32::from(length)).unwrap_or(0);
                self.c.bit_count -= length;
                let index = usize::from(table.first_symbol[usize::from(length)]) + offset as usize;
                return i32::from(table.symbols.get(index).copied().unwrap_or(0));
            }
            length += 1;
        }
        self.c.failed = true;
        -1
    }

    fn padding_valid(&self) -> bool {
        !self.c.failed
            && self.c.bit_count <= 7
            && (self.c.bit_count == 0
                || self.c.bits >> (32 - u32::from(self.c.bit_count)) == (1 << self.c.bit_count) - 1)
    }

    fn restart(&mut self) -> bool {
        if !self.padding_valid() || self.c.eobrun != 0 {
            return false;
        }
        let byte = self.src.at(self.c.pos);
        self.c.pos = self.c.pos.wrapping_add(1);
        if byte != 0xFF {
            return false;
        }
        let mut marker = self.src.at(self.c.pos);
        self.c.pos = self.c.pos.wrapping_add(1);
        while marker == 0xFF {
            marker = self.src.at(self.c.pos);
            self.c.pos = self.c.pos.wrapping_add(1);
        }
        if marker != 0xD0 + i32::from(self.c.restart_index) {
            return false;
        }
        self.c.restart_index = (self.c.restart_index + 1) & 7;
        self.c.bits = 0;
        self.c.bit_count = 0;
        self.c.marker_hit = false;
        self.c.predictor = [0; MAX_COMPONENTS];
        true
    }
}

fn extend(value: u32, size: u8) -> i32 {
    if size == 0 {
        return 0;
    }
    if value < 1 << (size - 1) { value as i32 - (1 << size) + 1 } else { value as i32 }
}

/// Coefficients (natural order) and the set of those decoded so far, of one block of the band.
struct Block<'b> {
    coef: &'b mut [i16],
    mask: &'b mut u64,
}

fn set_coefficient(block: &mut Block, zigzag: usize, value: i32) {
    let natural = usize::from(ZIGZAG[zigzag]);
    *block.mask |= 1 << natural;
    block.coef[natural] = value.clamp(-32768, 32767) as i16;
}

fn refine_coefficient<R: Read + Seek>(input: &mut BitReader<R>, block: &mut Block, natural: usize, p1: i32) {
    if !input.read_bit() {
        return;
    }
    let coef = &mut block.coef[natural];
    if i32::from(*coef) & p1 == 0 {
        *coef = if *coef >= 0 { i32::from(*coef) + p1 } else { i32::from(*coef) - p1 } as i16;
    }
}

fn decode_dc_first<R: Read + Seek>(
    st: &Tables,
    input: &mut BitReader<R>,
    scan: &Scan,
    scan_comp: usize,
    block: Option<&mut Block>,
) -> bool {
    let size = input.symbol(&st.pool[usize::from(scan.dc_table[scan_comp])], &st.lookaheads);
    if !(0..=11).contains(&size) {
        return false;
    }
    let comp = usize::from(scan.comp[scan_comp]);
    let bits = input.bits(size as u8);
    input.c.predictor[comp] = input.c.predictor[comp].wrapping_add(extend(bits, size as u8));
    if let Some(block) = block {
        let value = i64::from(input.c.predictor[comp]) * (1i64 << scan.al);
        block.coef[0] = value.clamp(-32768, 32767) as i16;
    }
    true
}

fn decode_dc_refine<R: Read + Seek>(input: &mut BitReader<R>, scan: &Scan, block: Option<&mut Block>) {
    if input.read_bit()
        && let Some(block) = block
    {
        block.coef[0] = (i32::from(block.coef[0]) | (1 << scan.al)) as i16;
    }
}

fn decode_ac_first<R: Read + Seek>(st: &Tables, input: &mut BitReader<R>, scan: &Scan, block: &mut Block) -> bool {
    if input.c.eobrun > 0 {
        input.c.eobrun -= 1;
        return true;
    }
    let table = &st.pool[usize::from(scan.ac_table)];
    let mut k = i32::from(scan.ss);
    while k <= i32::from(scan.se) {
        let rs = input.symbol(table, &st.lookaheads);
        if rs < 0 {
            return false;
        }
        let (r, s) = ((rs >> 4) as u8, (rs & 15) as u8);
        if s != 0 {
            k += i32::from(r);
            if k > i32::from(scan.se) || s > 10 {
                return false;
            }
            let value = extend(input.bits(s), s) * (1 << scan.al);
            set_coefficient(block, k as usize, value);
        } else if r == 15 {
            k += 15;
            if k > i32::from(scan.se) {
                return false;
            }
        } else {
            input.c.eobrun = 1 << r;
            if r != 0 {
                input.c.eobrun += input.bits(r);
            }
            input.c.eobrun -= 1;
            break;
        }
        k += 1;
    }
    true
}

fn decode_ac_refine<R: Read + Seek>(st: &Tables, input: &mut BitReader<R>, scan: &Scan, block: &mut Block) -> bool {
    let p1 = 1i32 << scan.al;
    let table = &st.pool[usize::from(scan.ac_table)];
    let se = i32::from(scan.se);
    let mut k = i32::from(scan.ss);
    if input.c.eobrun == 0 {
        while k <= se {
            let rs = input.symbol(table, &st.lookaheads);
            if rs < 0 {
                return false;
            }
            let mut r = rs >> 4;
            let s = rs & 15;
            let mut value = 0;
            if s != 0 {
                if s != 1 {
                    return false;
                }
                value = if input.read_bit() { p1 } else { -p1 };
            } else if r != 15 {
                input.c.eobrun = 1 << r;
                if r != 0 {
                    input.c.eobrun += input.bits(r as u8);
                }
                break;
            }
            // Skip `r` coefficients that are still zero; refine the nonzero ones on the way.
            loop {
                let natural = usize::from(ZIGZAG[k as usize]);
                if *block.mask & (1 << natural) != 0 {
                    refine_coefficient(input, block, natural, p1);
                } else {
                    r -= 1;
                    if r < 0 {
                        break;
                    }
                }
                k += 1;
                if k > se {
                    break;
                }
            }
            if r >= 0 {
                return false;
            }
            if value != 0 {
                if k > se {
                    return false;
                }
                set_coefficient(block, k as usize, value);
            }
            k += 1;
        }
    }
    if input.c.eobrun > 0 {
        while k <= se {
            let natural = usize::from(ZIGZAG[k as usize]);
            if *block.mask & (1 << natural) != 0 {
                refine_coefficient(input, block, natural, p1);
            }
            k += 1;
        }
        input.c.eobrun -= 1;
    }
    true
}

fn begin_unit<R: Read + Seek>(input: &mut BitReader<R>, scan: &Scan) -> bool {
    if !input.src.poll() || input.c.failed || input.c.units_remaining == 0 {
        return false;
    }
    input.c.units_remaining -= 1;
    if scan.restart_interval == 0 {
        return true;
    }
    if input.c.units_to_restart == 0 {
        if !input.restart() {
            return false;
        }
        input.c.units_to_restart = scan.restart_interval;
    }
    input.c.units_to_restart -= 1;
    true
}

fn finish_unit<R>(input: &BitReader<R>, scan: &Scan) -> bool {
    !input.c.failed
        && input.c.eobrun <= input.c.units_remaining
        && (scan.restart_interval == 0 || input.c.eobrun <= u32::from(input.c.units_to_restart))
}

/// A block whose only coefficient is DC: one level, without the IDCT.
fn fill_dc_block(dc: i16, quant0: u16, out: &mut [u8], stride: usize) {
    let f = (i32::from(dc) * i32::from(quant0)).clamp(-8191, 8191);
    let t = (f * 362 + 64) >> 7;
    let level = (128 + ((362 * t + (1 << 12)) >> 13)).clamp(0, 255) as u8;
    for row in 0..8 {
        out[row * stride..row * stride + 8].fill(level);
    }
}

fn idct_block(basis: &[[i16; 8]; 8], coef: &[i16], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    let mut t = [[0i32; 8]; 8];
    for v in 0..8 {
        let f: [i32; 8] =
            std::array::from_fn(|u| (i32::from(coef[v * 8 + u]) * i32::from(quant[v * 8 + u])).clamp(-8191, 8191));
        let used = f.iter().any(|&value| value != 0);
        for x in 0..8 {
            let sum: i32 = if used { (0..8).map(|u| f[u] * i32::from(basis[x][u])).sum() } else { 0 };
            t[v][x] = (sum + 64) >> 7;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let sum: i32 = (0..8).map(|v| i32::from(basis[y][v]) * t[v][x]).sum();
            out[y * stride + x] = (128 + ((sum + (1 << 12)) >> 13)).clamp(0, 255) as u8;
        }
    }
}

/// How the luma blocks divide into bands.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    luma_cols: u16,
    luma_rows: u16,
    mcu_cols: u16,
    padded_cols: u16,
    band_block_rows: u8,
    band_count: u16,
}

fn geometry_for(info: &ProgressiveInfo) -> Geometry {
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let luma_cols = width.div_ceil(8) as u16;
    let luma_rows = height.div_ceil(8) as u16;
    if info.component_count == 1 {
        return Geometry {
            luma_cols,
            luma_rows,
            mcu_cols: luma_cols,
            padded_cols: luma_cols,
            band_block_rows: 1,
            band_count: luma_rows,
        };
    }
    let (max_h, max_v) = (u32::from(info.max_horizontal), u32::from(info.max_vertical));
    let mcu_cols = width.div_ceil(8 * max_h) as u16;
    Geometry {
        luma_cols,
        luma_rows,
        mcu_cols,
        padded_cols: mcu_cols * info.max_horizontal as u16,
        band_block_rows: info.max_vertical,
        band_count: height.div_ceil(8 * max_v) as u16,
    }
}

/// Bytes of the band buffers of an image: coefficients, masks and pixels of one band; 0 when
/// the frame is not one the decoder accepts.
pub fn band_bytes(info: &ProgressiveInfo) -> usize {
    // 0 for a frame the decoder refuses, as `workspaceBytes` in C++.
    if !valid_geometry(info) {
        return 0;
    }
    let g = geometry_for(info);
    let blocks = usize::from(g.band_block_rows) * usize::from(g.padded_cols);
    blocks * (8 + 64 * 2) + 64 * usize::from(g.padded_cols)
}

/// The memory of [`ProgressiveDecoder`] for an image: its tables and [`band_bytes`].
pub(crate) fn progressive_decoder_bytes(info: &ProgressiveInfo) -> usize {
    std::mem::size_of::<Tables>()
        + TABLE_POOL * std::mem::size_of::<HuffmanTable>()
        + MAX_LOOKAHEADS * std::mem::size_of::<[u16; 256]>()
        + band_bytes(info)
}

/// Reads the frame header: the size and components of a progressive JPEG, or why it cannot be
/// decoded. The position of `input` is kept.
pub fn probe<R: Read + Seek>(input: &mut R, should_abort: &mut dyn FnMut() -> bool) -> Outcome<ProgressiveInfo> {
    let entry = input.stream_position().map_err(|_| ProgressiveError::Io)?;
    let size = input.seek(SeekFrom::End(0)).map_err(|_| ProgressiveError::Io)?;
    let result = probe_frame(input, size, should_abort);
    input.seek(SeekFrom::Start(entry)).map_err(|_| ProgressiveError::Io)?;
    result
}

fn probe_frame<R: Read + Seek>(
    input: &mut R,
    size: u64,
    should_abort: &mut dyn FnMut() -> bool,
) -> Outcome<ProgressiveInfo> {
    let mut win = Window::new(0);
    let mut src = Source { input, should_abort, win: &mut win };
    let finish = |src: &Source<R>, result: Outcome<ProgressiveInfo>| match src.win.failure {
        Some(failure) => Err(failure),
        None => result,
    };
    if !src.poll() {
        return finish(&src, Err(ProgressiveError::Aborted));
    }
    if size > MAX_FILE_BYTES {
        return finish(&src, Err(ProgressiveError::Unsupported));
    }
    src.win.size = size as u32;
    if src.at(0) != 0xFF || src.at(1) != 0xD8 {
        let failure = src.input_failure();
        return finish(&src, Err(failure));
    }
    let mut p: u32 = 2;
    let mut transform = -1;
    loop {
        let c = src.at(p);
        p = p.wrapping_add(1);
        if c != 0xFF {
            let failure = src.input_failure();
            return finish(&src, Err(failure));
        }
        let mut marker = src.at(p);
        p = p.wrapping_add(1);
        while marker == 0xFF {
            marker = src.at(p);
            p = p.wrapping_add(1);
        }
        if marker < 0 {
            let failure = src.input_failure();
            return finish(&src, Err(failure));
        }
        if matches!(marker, 0 | 0xD8 | 0xD9 | 0xDA | 0x01 | 0xD0..=0xD7) {
            return finish(&src, Err(ProgressiveError::InvalidData));
        }
        let length = src.word(p);
        if length < 2 || p > src.win.size || length as u32 > src.win.size - p {
            let failure = src.input_failure();
            return finish(&src, Err(failure));
        }
        if is_start_of_frame(marker) {
            if marker != 0xC2 {
                return finish(&src, Err(ProgressiveError::Unsupported));
            }
            let result = read_frame(&mut src, p + 2, p + length as u32).and_then(|info| {
                if supported_color(&info, transform) { Ok(info) } else { Err(ProgressiveError::Unsupported) }
            });
            return finish(&src, result);
        }
        if marker == 0xEE
            && let Err(error) = read_adobe(&mut src, p + 2, p + length as u32, &mut transform)
        {
            return finish(&src, Err(error));
        }
        p += length as u32;
    }
}

/// Decodes the luma of a progressive JPEG whose frame [`probe`] read, and hands it to `band`
/// eight rows at a time (fewer at the bottom): `band(y, pixels, width, rows, stride)`, where row
/// `r` of the band is `pixels[r * stride..][..width]`. A `false` from `band` stops decoding with
/// [`ProgressiveError::Stopped`]. Memory: about 12 KiB of tables plus [`band_bytes`], which
/// must fit `budget` (its size limits and its bytes), or [`ProgressiveError::TooLarge`] before
/// anything is allocated. The position of `input` is kept.
pub fn decode<R: Read + Seek>(
    input: &mut R,
    info: &ProgressiveInfo,
    budget: &MemoryBudget,
    should_abort: &mut dyn FnMut() -> bool,
    band: &mut BandSink,
) -> Outcome {
    if !valid_geometry(info) {
        return Err(ProgressiveError::InvalidData);
    }
    if u32::from(info.width) > budget.max_width
        || u32::from(info.height) > budget.max_height
        || progressive_decoder_bytes(info) > budget.bytes
    {
        return Err(ProgressiveError::TooLarge);
    }
    let entry = input.stream_position().map_err(|_| ProgressiveError::Io)?;
    let result = decode_bands(&mut *input, info, should_abort, band);
    input.seek(SeekFrom::Start(entry)).map_err(|_| ProgressiveError::Io)?;
    result
}

fn decode_bands<R: Read + Seek>(
    input: R,
    info: &ProgressiveInfo,
    should_abort: &mut dyn FnMut() -> bool,
    band: &mut BandSink,
) -> Outcome {
    let mut decoder = ProgressiveDecoder::open(input, info, should_abort)?;
    while let Some((y, rows)) = decoder.next_block_row(should_abort)? {
        if !band(y, &decoder.pixels, decoder.info.width, rows, decoder.stride() as u16) {
            return Err(ProgressiveError::Stopped);
        }
    }
    decoder.finish(should_abort)
}

/// A progressive JPEG being decoded, one row of blocks (eight rows of pixels) at a time: the
/// tables, a cursor in every luma scan and the buffers of one band. It owns its input and reads
/// it at random.
pub struct ProgressiveDecoder<R> {
    input: R,
    win: Window,
    st: Box<Tables>,
    info: ProgressiveInfo,
    g: Geometry,
    cursors: [Cursor; MAX_LUMA_SCANS],
    masks: Vec<u64>,
    coefs: Vec<i16>,
    pixels: Vec<u8>,
    /// The band and the row of blocks in it decoded next.
    band: u16,
    block_row: u8,
    /// The rows of the last row of blocks not yet taken by [`RowSource::next_row`].
    row: u16,
    rows: u16,
    /// The rows given by [`RowSource::next_row`].
    rows_given: u32,
}

/// An empty vector with room for `len` elements, or [`ProgressiveError::OutOfMemory`].
fn try_zeroed<T: Clone + Default>(len: usize) -> Outcome<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(len).map_err(|_| ProgressiveError::OutOfMemory)?;
    buffer.resize(len, T::default());
    Ok(buffer)
}

impl<R: Read + Seek> ProgressiveDecoder<R> {
    /// Indexes the scans of the file, whose frame [`probe`] read as `info`, and makes the buffers
    /// of one band. Decoding starts at the beginning of `input`, wherever it is. The decoder and
    /// the pipeline of `config` must fit its budget, or [`ConvertError::TooLarge`] before anything
    /// is allocated; a band that cannot be allocated is [`ConvertError::OutOfMemory`].
    pub fn new(
        input: R,
        info: &ProgressiveInfo,
        config: &ConvertConfig,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<Self, ConvertError> {
        if !valid_geometry(info) {
            return Err(ConvertError::Progressive(ProgressiveError::InvalidData));
        }
        config.check_budget(u32::from(info.width), u32::from(info.height), progressive_decoder_bytes(info))?;
        Self::open(input, info, should_abort).map_err(progressive_error)
    }

    /// [`Self::new`] once the budget is checked.
    fn open(mut input: R, info: &ProgressiveInfo, should_abort: &mut dyn FnMut() -> bool) -> Outcome<Self> {
        let size = input.seek(SeekFrom::End(0)).map_err(|_| ProgressiveError::Io)?;
        if !valid_geometry(info) {
            return Err(ProgressiveError::InvalidData);
        }
        if should_abort() {
            return Err(ProgressiveError::Aborted);
        }
        if size > MAX_FILE_BYTES {
            return Err(ProgressiveError::Unsupported);
        }
        let g = geometry_for(info);
        let mut st = Tables::new();
        let mut win = Window::new(size as u32);
        let mut src = Source { input: &mut input, should_abort, win: &mut win };
        let indexed = start_scans(&mut st, &mut src, info, &g);
        let cursors = match src.win.failure {
            Some(failure) => return Err(failure),
            None => indexed?,
        };
        let band_blocks = usize::from(g.band_block_rows) * usize::from(g.padded_cols);
        let stride = usize::from(g.padded_cols) * 8;
        Ok(Self {
            input,
            win,
            st,
            info: *info,
            g,
            cursors,
            masks: try_zeroed(band_blocks)?,
            coefs: try_zeroed(band_blocks * 64)?,
            pixels: try_zeroed(stride * 8)?,
            band: 0,
            block_row: 0,
            row: 0,
            rows: 0,
            rows_given: 0,
        })
    }

    /// The bytes from one row of pixels to the next in the buffer of [`Self::next_block_row`].
    fn stride(&self) -> usize {
        usize::from(self.g.padded_cols) * 8
    }

    /// Decodes the next row of blocks: its first row `y` and its number of rows (8, fewer at the
    /// bottom), the pixels in the decoder's buffer; `None` after the last.
    fn next_block_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Outcome<Option<(u16, u16)>> {
        loop {
            if self.band >= self.g.band_count {
                return Ok(None);
            }
            let first_row = usize::from(self.band) * usize::from(self.g.band_block_rows);
            let y = (first_row + usize::from(self.block_row)) * 8;
            if self.block_row >= self.g.band_block_rows || y >= usize::from(self.st.height) {
                self.band += 1;
                self.block_row = 0;
                continue;
            }
            let mut src = Source { input: &mut self.input, should_abort, win: &mut self.win };
            let mut decoded = Ok(());
            if self.block_row == 0 {
                decoded = decode_band(
                    &self.st,
                    &mut src,
                    &mut self.cursors,
                    &self.g,
                    self.band,
                    &mut self.masks,
                    &mut self.coefs,
                );
            }
            let decoded = decoded.and_then(|()| {
                let row = usize::from(self.block_row);
                render_block_row(&self.st, &mut src, &self.g, row, &self.masks, &self.coefs, &mut self.pixels)
            });
            // A failed read or a request to stop explains whatever went wrong after it.
            if let Some(failure) = src.win.failure {
                return Err(failure);
            }
            decoded?;
            self.block_row += 1;
            let rows = 8.min(usize::from(self.st.height) - y) as u16;
            return Ok(Some((y as u16, rows)));
        }
    }

    /// After the last row: every scan must end where its data ends.
    fn finish(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Outcome {
        let mut src = Source { input: &mut self.input, should_abort, win: &mut self.win };
        for (cursor, scan) in self.cursors.iter_mut().zip(&self.st.scans).take(usize::from(self.st.scan_count)) {
            let reader = BitReader { src: &mut src, c: cursor };
            if !reader.padding_valid()
                || reader.c.units_remaining != 0
                || reader.c.eobrun != 0
                || reader.c.pos != scan.data_end
            {
                return Err(src.win.failure.unwrap_or(ProgressiveError::InvalidData));
            }
        }
        src.win.failure.map_or(Ok(()), Err)
    }
}

impl<R: Read + Seek> RowSource for ProgressiveDecoder<R> {
    fn info(&self) -> SourceInfo {
        SourceInfo { width: u32::from(self.info.width), height: u32::from(self.info.height) }
    }

    fn next_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        if self.rows_given >= u32::from(self.info.height) {
            return Err(ConvertError::InvalidData);
        }
        if self.row == self.rows {
            let Some((_, rows)) = self.next_block_row(should_abort).map_err(progressive_error)? else {
                return Err(ConvertError::Progressive(ProgressiveError::InvalidData));
            };
            (self.row, self.rows) = (0, rows);
        }
        let width = usize::from(self.info.width);
        let row = usize::from(self.row);
        self.row += 1;
        self.rows_given += 1;
        Ok(&self.pixels[row * self.stride()..][..width])
    }

    fn finish(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        ProgressiveDecoder::finish(self, should_abort).map_err(progressive_error)
    }
}

/// The error of a conversion for an error of the decoder.
pub(crate) fn progressive_error(error: ProgressiveError) -> ConvertError {
    match error {
        ProgressiveError::Aborted => ConvertError::Aborted,
        ProgressiveError::TooLarge => ConvertError::TooLarge,
        ProgressiveError::OutOfMemory => ConvertError::OutOfMemory,
        error => ConvertError::Progressive(error),
    }
}

/// Indexes the scans, checks them against the frame [`probe`] read and puts a cursor at the start
/// of every one.
fn start_scans<R: Read + Seek>(
    st: &mut Tables,
    src: &mut Source<R>,
    info: &ProgressiveInfo,
    g: &Geometry,
) -> Outcome<[Cursor; MAX_LUMA_SCANS]> {
    index_scans(st, src)?;
    if st.width != info.width
        || st.height != info.height
        || st.comp_count != info.component_count
        || st.max_h != info.max_horizontal
        || st.max_v != info.max_vertical
    {
        return Err(ProgressiveError::InvalidData);
    }
    for (actual, expected) in st.comps.iter().zip(&info.components).take(usize::from(st.comp_count)) {
        if actual.id != expected.id
            || actual.h != expected.horizontal
            || actual.v != expected.vertical
            || actual.quantizer != expected.quantizer
        {
            return Err(ProgressiveError::InvalidData);
        }
    }
    if !supported_color(info, st.adobe_transform) {
        return Err(ProgressiveError::Unsupported);
    }
    for x in 0..8 {
        for u in 0..8 {
            st.basis[x][u] = if u == 0 { 362 } else { COS16[((2 * x + 1) * u) % 32] };
        }
    }
    let mut cursors = [Cursor::default(); MAX_LUMA_SCANS];
    for (cursor, scan) in cursors.iter_mut().zip(&st.scans).take(usize::from(st.scan_count)) {
        *cursor = Cursor {
            pos: scan.data_start,
            units_to_restart: scan.restart_interval,
            units_remaining: if scan.comp_count > 1 {
                u32::from(g.mcu_cols) * u32::from(g.band_count)
            } else {
                u32::from(g.luma_cols) * u32::from(g.luma_rows)
            },
            ..Default::default()
        };
    }
    Ok(cursors)
}

/// Advances every scan over the blocks of band `index`, leaving its coefficients in `coefs`.
fn decode_band<R: Read + Seek>(
    st: &Tables,
    src: &mut Source<R>,
    cursors: &mut [Cursor; MAX_LUMA_SCANS],
    g: &Geometry,
    index: u16,
    masks: &mut [u64],
    coefs: &mut [i16],
) -> Outcome {
    masks.fill(0);
    coefs.fill(0);
    let padded = usize::from(g.padded_cols);
    let block_at = |masks: &'_ mut [u64], coefs: &'_ mut [i16], row: usize, col: usize| -> Option<(usize, usize)> {
        let index = row * padded + col;
        (index < masks.len() && (index + 1) * 64 <= coefs.len()).then_some((index, index * 64))
    };
    let first_row = usize::from(index) * usize::from(g.band_block_rows);

    for (scan, cursor) in st.scans.iter().zip(cursors.iter_mut()).take(usize::from(st.scan_count)) {
        let mut input = BitReader { src: &mut *src, c: cursor };
        if scan.comp_count > 1 {
            for mx in 0..usize::from(g.mcu_cols) {
                if !begin_unit(&mut input, scan) {
                    return Err(ProgressiveError::InvalidData);
                }
                for k in 0..usize::from(scan.comp_count) {
                    let comp = st.comps[usize::from(scan.comp[k])];
                    for by in 0..usize::from(comp.v) {
                        for bx in 0..usize::from(comp.h) {
                            let target = if scan.comp[k] == 0 {
                                block_at(masks, coefs, by, mx * usize::from(st.max_h) + bx)
                            } else {
                                None
                            };
                            let mut block = target.map(|(mask, coef)| {
                                let (mask, coef) = (&mut masks[mask], &mut coefs[coef..coef + 64]);
                                Block { coef, mask }
                            });
                            if scan.ah == 0 {
                                if !decode_dc_first(st, &mut input, scan, k, block.as_mut()) {
                                    return Err(ProgressiveError::InvalidData);
                                }
                            } else {
                                decode_dc_refine(&mut input, scan, block.as_mut());
                            }
                            if input.c.failed {
                                return Err(input.src.input_failure());
                            }
                        }
                    }
                }
                if !finish_unit(&input, scan) {
                    return Err(input.src.input_failure());
                }
            }
            continue;
        }

        let last_row = (first_row + usize::from(g.band_block_rows)).min(usize::from(g.luma_rows));
        for row in first_row..last_row {
            for col in 0..usize::from(g.luma_cols) {
                if !begin_unit(&mut input, scan) {
                    return Err(ProgressiveError::InvalidData);
                }
                let Some((mask, coef)) = block_at(masks, coefs, row - first_row, col) else {
                    return Err(ProgressiveError::InvalidData);
                };
                let mut block = Block { coef: &mut coefs[coef..coef + 64], mask: &mut masks[mask] };
                let ok = if scan.ss == 0 {
                    if scan.ah == 0 {
                        decode_dc_first(st, &mut input, scan, 0, Some(&mut block))
                    } else {
                        decode_dc_refine(&mut input, scan, Some(&mut block));
                        true
                    }
                } else if scan.ah == 0 {
                    decode_ac_first(st, &mut input, scan, &mut block)
                } else {
                    decode_ac_refine(st, &mut input, scan, &mut block)
                };
                if !ok || !finish_unit(&input, scan) {
                    return Err(input.src.input_failure());
                }
            }
        }
    }
    match src.win.failure {
        Some(failure) => Err(failure),
        None => Ok(()),
    }
}

/// The pixels of row `r` of blocks of the band decoded last, from its coefficients.
fn render_block_row<R: Read + Seek>(
    st: &Tables,
    src: &mut Source<R>,
    g: &Geometry,
    r: usize,
    masks: &[u64],
    coefs: &[i16],
    pixels: &mut [u8],
) -> Outcome {
    let padded = usize::from(g.padded_cols);
    let quant = &st.quant[usize::from(st.comps[0].quantizer)];
    let cols_needed = usize::from(st.width).div_ceil(8);
    let stride = padded * 8;
    for col in 0..cols_needed {
        if !src.poll() {
            return Err(src.input_failure());
        }
        let index = r * padded + col;
        if index >= masks.len() || (index + 1) * 64 > coefs.len() {
            return Err(ProgressiveError::InvalidData);
        }
        let out = &mut pixels[col * 8..];
        if masks[index] & !1 == 0 {
            fill_dc_block(coefs[index * 64], quant[0], out, stride);
        } else {
            idct_block(&st.basis, &coefs[index * 64..index * 64 + 64], quant, out, stride);
        }
    }
    Ok(())
}
