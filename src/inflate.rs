//! Streaming zlib inflate: a literal port of `tinfl_decompress` from miniz 1.15 (Rich Geldreich,
//! public domain), as pngle 1.0.2 bundles and calls it: zlib header parsed, more input always
//! possible, output into a 32 KiB wrapping dictionary, 64-bit bit buffer.
//!
//! Literal, not merely compatible, because the converter's outcome depends on more than the
//! bytes inflated: when the dictionary is handed on (full, or at the end of the stream), how
//! many input bytes a call takes (the bit buffer reads ahead), and what tinfl 1.15 tolerates
//! (an incomplete code of one symbol, distance codes 30 and 31, length codes 286 and 287).
//! The C coroutine becomes a state machine: every `TINFL_CR_RETURN` is a [`State`] that the
//! next call resumes at.
//!
//! The host build of the C++ oracle has the 64-bit bit buffer ported here; the ESP32 builds of
//! the firmware use the 32-bit one, which reads ahead in two bytes instead of four. The inflated
//! bytes are the same; only where a stream with trailing bytes inside IDAT stalls can differ.
//!
//! One deliberate difference: a match of length 0 (codes 286 and 287) copies three bytes in C,
//! past the end of the dictionary when fewer than three are left (memory corruption there); the
//! port fails the stream in that case instead.

/// Size of the dictionary, which is also the output buffer (`TINFL_LZ_DICT_SIZE`).
pub(crate) const DICT_SIZE: usize = 32768;

const FAST_LOOKUP_BITS: u32 = 10;
const FAST_LOOKUP_SIZE: usize = 1 << FAST_LOOKUP_BITS;
const MAX_SYMBOLS_0: usize = 288;
const MAX_SYMBOLS_1: usize = 32;
const TREE_SIZE: usize = MAX_SYMBOLS_0 * 2;
const LEN_CODES_SIZE: usize = MAX_SYMBOLS_0 + MAX_SYMBOLS_1 + 137;

const LENGTH_BASE: [u32; 31] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
    0, 0,
];
const LENGTH_EXTRA: [u32; 31] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0, 0, 0];
const DIST_BASE: [u32; 32] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577, 0, 0,
];
const DIST_EXTRA: [u32; 32] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 0, 0];
const LENGTH_DEZIGZAG: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
const MIN_TABLE_SIZES: [u32; 3] = [257, 1, 4];

/// Result of one call, as `tinfl_status` (`TINFL_STATUS_BAD_PARAM` cannot happen here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Failed,
    Adler32Mismatch,
    Done,
    NeedsMoreInput,
    HasMoreOutput,
}

impl Status {
    /// `status < TINFL_STATUS_DONE`.
    pub(crate) fn is_error(self) -> bool {
        matches!(self, Status::Failed | Status::Adler32Mismatch)
    }
}

/// Where the next call resumes: the `state_index` of the C coroutine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Start,
    ZlibHeader0,
    ZlibHeader1,
    BlockHeader,
    StoredHeader,
    StoredBits,
    StoredBitsWrite,
    StoredCopy,
    TableSizes,
    CodeSizes,
    BuildTables,
    /// `fill`: suspended inside `TINFL_HUFF_BITBUF_FILL`.
    CodeLengths {
        fill: bool,
    },
    CodeLengthExtra,
    Literals,
    Literal {
        fill: bool,
    },
    LiteralWrite,
    LengthExtra,
    Distance {
        fill: bool,
    },
    DistanceExtra,
    CopySlow,
    CopySlowWrite,
    BlockEnd,
    Adler,
    Done,
    Failed,
}

/// The stream cannot go on: an index a valid stream never produces, or the length-0 match at
/// the end of the dictionary.
struct Corrupt;

#[derive(Clone)]
struct HuffTable {
    code_size: [u8; MAX_SYMBOLS_0],
    look_up: [i16; FAST_LOOKUP_SIZE],
    tree: [i16; TREE_SIZE],
}

impl HuffTable {
    fn new() -> Self {
        Self { code_size: [0; MAX_SYMBOLS_0], look_up: [0; FAST_LOOKUP_SIZE], tree: [0; TREE_SIZE] }
    }

    /// `m_tree[index]`; out of range only for codes a valid table never builds.
    fn node(&self, index: i32) -> Result<i32, Corrupt> {
        usize::try_from(index).ok().and_then(|i| self.tree.get(i)).map(|&v| i32::from(v)).ok_or(Corrupt)
    }
}

/// Input of one call.
struct Input<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Input<'_> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn next(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }
}

/// `tinfl_decompressor`; its tables (about 11 KiB) are on the heap.
pub(crate) struct Inflater {
    state: State,
    num_bits: u32,
    zhdr0: u32,
    zhdr1: u32,
    z_adler32: u32,
    final_: u32,
    block_type: i32,
    check_adler32: u32,
    dist: u32,
    counter: u32,
    num_extra: u32,
    table_sizes: [u32; 3],
    bit_buf: u64,
    dist_from_out_buf_start: usize,
    tables: Vec<HuffTable>,
    raw_header: [u8; 4],
    len_codes: Vec<u8>,
}

impl Inflater {
    /// `tinfl_init`.
    pub(crate) fn new() -> Self {
        Self {
            state: State::Start,
            num_bits: 0,
            zhdr0: 0,
            zhdr1: 0,
            z_adler32: 1,
            final_: 0,
            block_type: 0,
            check_adler32: 1,
            dist: 0,
            counter: 0,
            num_extra: 0,
            table_sizes: [0; 3],
            bit_buf: 0,
            dist_from_out_buf_start: 0,
            tables: vec![HuffTable::new(); 3],
            raw_header: [0; 4],
            len_codes: vec![0; LEN_CODES_SIZE],
        }
    }

    /// `tinfl_decompress(r, input, .., out, out + out_pos, DICT_SIZE - out_pos,
    /// TINFL_FLAG_HAS_MORE_INPUT | TINFL_FLAG_PARSE_ZLIB_HEADER)`: `out` is the whole
    /// dictionary, new bytes go from `out_pos` to its end. Returns the status, the input bytes
    /// taken and the output bytes written.
    pub(crate) fn decompress(&mut self, input: &[u8], out: &mut [u8], out_pos: usize) -> (Status, usize, usize) {
        debug_assert_eq!(out.len(), DICT_SIZE);
        let mut input = Input { data: input, pos: 0 };
        let mut cur = out_pos.min(out.len());
        let start = cur;
        let status = match self.run(&mut input, out, &mut cur) {
            Ok(status) => status,
            Err(Corrupt) => {
                self.state = State::Failed;
                Status::Failed
            }
        };
        let written = cur - start;
        let mut status = status;
        if !status.is_error() {
            self.check_adler32 = adler32(self.check_adler32, &out[start..cur]);
            if status == Status::Done && self.check_adler32 != self.z_adler32 {
                status = Status::Adler32Mismatch;
            }
        }
        (status, input.pos, written)
    }

    /// `TINFL_GET_BITS`: `None` when the input ran out (the call returns, and the next one
    /// continues filling the bit buffer).
    fn get_bits(&mut self, input: &mut Input, n: u32) -> Option<u32> {
        while self.num_bits < n {
            let c = input.next()?;
            self.bit_buf |= u64::from(c) << self.num_bits;
            self.num_bits += 8;
        }
        let bits = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.num_bits -= n;
        Some(bits)
    }

    /// `TINFL_SKIP_BITS(num_bits & 7)`: never needs input.
    fn align_to_byte(&mut self) {
        let n = self.num_bits & 7;
        self.bit_buf >>= n;
        self.num_bits -= n;
    }

    /// `TINFL_HUFF_DECODE` with table `t`. `Ok(None)`: the input ran out inside
    /// `TINFL_HUFF_BITBUF_FILL`; call again with `resumed` set.
    fn huff_decode(&mut self, input: &mut Input, t: usize, resumed: bool) -> Result<Option<u32>, Corrupt> {
        let mut fill = resumed;
        if !resumed && self.num_bits < 15 {
            if input.remaining() < 2 {
                fill = true;
            } else {
                let (b0, b1) = (input.next().ok_or(Corrupt)?, input.next().ok_or(Corrupt)?);
                self.bit_buf |= (u64::from(b0) << self.num_bits) | (u64::from(b1) << (self.num_bits + 8));
                self.num_bits += 16;
            }
        }
        if fill {
            // On resumption the loop continues inside its TINFL_GET_BYTE, past the check.
            let mut check = !resumed;
            loop {
                if check {
                    let table = &self.tables[t];
                    let mut temp = i32::from(table.look_up[(self.bit_buf & (FAST_LOOKUP_SIZE as u64 - 1)) as usize]);
                    if temp >= 0 {
                        let code_len = (temp >> 9) as u32;
                        if code_len != 0 && self.num_bits >= code_len {
                            break;
                        }
                    } else if self.num_bits > FAST_LOOKUP_BITS {
                        let mut code_len = FAST_LOOKUP_BITS;
                        loop {
                            temp = table.node(!temp + ((self.bit_buf >> code_len) & 1) as i32)?;
                            code_len += 1;
                            if !(temp < 0 && self.num_bits > code_len) {
                                break;
                            }
                        }
                        if temp >= 0 {
                            break;
                        }
                    }
                }
                check = true;
                let Some(c) = input.next() else { return Ok(None) };
                self.bit_buf |= u64::from(c) << self.num_bits;
                self.num_bits += 8;
                if self.num_bits >= 15 {
                    break;
                }
            }
        }
        let (symbol, code_len) = decode_symbol(&self.tables[t], self.bit_buf)?;
        let symbol = if code_len.masked { symbol & 511 } else { symbol };
        self.consume_bits(code_len.bits)?;
        Ok(Some(symbol as u32))
    }

    fn consume_bits(&mut self, n: u32) -> Result<(), Corrupt> {
        // Never more than the buffer holds for the tables tinfl builds; checked all the same.
        self.num_bits = self.num_bits.checked_sub(n).ok_or(Corrupt)?;
        self.bit_buf >>= n;
        Ok(())
    }

    /// Builds table `t` from its code sizes; false where tinfl fails the stream (state 35).
    fn build_table(&mut self, t: usize) -> Result<bool, Corrupt> {
        let size = self.table_sizes[t] as usize;
        let table = &mut self.tables[t];
        let mut total_syms = [0u32; 16];
        table.look_up.fill(0);
        table.tree.fill(0);
        for &code_size in table.code_size.get(..size).ok_or(Corrupt)? {
            *total_syms.get_mut(usize::from(code_size)).ok_or(Corrupt)? += 1;
        }
        let mut next_code = [0u32; 17];
        let (mut used_syms, mut total) = (0u32, 0u32);
        for i in 1..=15 {
            used_syms += total_syms[i];
            total = (total + total_syms[i]) << 1;
            next_code[i + 1] = total;
        }
        if total != 65536 && used_syms > 1 {
            return Ok(false);
        }
        let mut tree_next: i32 = -1;
        for sym_index in 0..size {
            let code_size = u32::from(table.code_size[sym_index]);
            if code_size == 0 {
                continue;
            }
            let mut cur_code = next_code[code_size as usize];
            next_code[code_size as usize] = cur_code.wrapping_add(1);
            let mut rev_code = 0u32;
            for _ in 0..code_size {
                rev_code = (rev_code << 1) | (cur_code & 1);
                cur_code >>= 1;
            }
            if code_size <= FAST_LOOKUP_BITS {
                let k = ((code_size << 9) | sym_index as u32) as i16;
                while (rev_code as usize) < FAST_LOOKUP_SIZE {
                    table.look_up[rev_code as usize] = k;
                    rev_code += 1 << code_size;
                }
                continue;
            }
            let slot = (rev_code as usize) & (FAST_LOOKUP_SIZE - 1);
            let mut tree_cur = i32::from(table.look_up[slot]);
            if tree_cur == 0 {
                table.look_up[slot] = tree_next as i16;
                tree_cur = tree_next;
                tree_next -= 2;
            }
            rev_code >>= FAST_LOOKUP_BITS - 1;
            let mut j = code_size;
            while j > FAST_LOOKUP_BITS + 1 {
                rev_code >>= 1;
                tree_cur -= (rev_code & 1) as i32;
                let index = usize::try_from(-tree_cur - 1).map_err(|_| Corrupt)?;
                let node = table.tree.get_mut(index).ok_or(Corrupt)?;
                if *node == 0 {
                    *node = tree_next as i16;
                    tree_cur = tree_next;
                    tree_next -= 2;
                } else {
                    tree_cur = i32::from(*node);
                }
                j -= 1;
            }
            rev_code >>= 1;
            tree_cur -= (rev_code & 1) as i32;
            let index = usize::try_from(-tree_cur - 1).map_err(|_| Corrupt)?;
            *table.tree.get_mut(index).ok_or(Corrupt)? = sym_index as i16;
        }
        Ok(true)
    }

    /// The body of `tinfl_decompress` between `TINFL_CR_BEGIN` and `common_exit`.
    fn run(&mut self, input: &mut Input, out: &mut [u8], cur: &mut usize) -> Result<Status, Corrupt> {
        let end = out.len();
        let mask = DICT_SIZE - 1;
        loop {
            match self.state {
                State::Start => {
                    self.bit_buf = 0;
                    self.num_bits = 0;
                    self.dist = 0;
                    self.counter = 0;
                    self.num_extra = 0;
                    self.zhdr0 = 0;
                    self.zhdr1 = 0;
                    self.z_adler32 = 1;
                    self.check_adler32 = 1;
                    self.state = State::ZlibHeader0;
                }
                State::ZlibHeader0 => {
                    let Some(c) = input.next() else { return Ok(Status::NeedsMoreInput) };
                    self.zhdr0 = u32::from(c);
                    self.state = State::ZlibHeader1;
                }
                State::ZlibHeader1 => {
                    let Some(c) = input.next() else { return Ok(Status::NeedsMoreInput) };
                    self.zhdr1 = u32::from(c);
                    let window = 1u32 << (8 + (self.zhdr0 >> 4));
                    let bad = !(self.zhdr0 * 256 + self.zhdr1).is_multiple_of(31)
                        || self.zhdr1 & 32 != 0
                        || self.zhdr0 & 15 != 8
                        || window > 32768
                        || (DICT_SIZE as u32) < window;
                    self.state = if bad { State::Failed } else { State::BlockHeader };
                }
                State::BlockHeader => {
                    let Some(bits) = self.get_bits(input, 3) else { return Ok(Status::NeedsMoreInput) };
                    self.final_ = bits;
                    self.block_type = (bits >> 1) as i32;
                    match self.block_type {
                        0 => {
                            self.align_to_byte();
                            self.counter = 0;
                            self.state = State::StoredHeader;
                        }
                        3 => self.state = State::Failed,
                        1 => {
                            self.table_sizes[0] = 288;
                            self.table_sizes[1] = 32;
                            self.tables[1].code_size[..32].fill(5);
                            let sizes = &mut self.tables[0].code_size;
                            sizes[..=143].fill(8);
                            sizes[144..=255].fill(9);
                            sizes[256..=279].fill(7);
                            sizes[280..=287].fill(8);
                            self.state = State::BuildTables;
                        }
                        _ => {
                            self.counter = 0;
                            self.state = State::TableSizes;
                        }
                    }
                }
                State::StoredHeader => {
                    while self.counter < 4 {
                        let byte = if self.num_bits != 0 {
                            match self.get_bits(input, 8) {
                                Some(bits) => bits as u8,
                                None => return Ok(Status::NeedsMoreInput),
                            }
                        } else {
                            match input.next() {
                                Some(c) => c,
                                None => return Ok(Status::NeedsMoreInput),
                            }
                        };
                        self.raw_header[self.counter as usize] = byte;
                        self.counter += 1;
                    }
                    let length = u32::from(self.raw_header[0]) | (u32::from(self.raw_header[1]) << 8);
                    let check = 0xFFFF ^ (u32::from(self.raw_header[2]) | (u32::from(self.raw_header[3]) << 8));
                    self.counter = length;
                    self.state = if length != check { State::Failed } else { State::StoredBits };
                }
                State::StoredBits => {
                    if self.counter != 0 && self.num_bits != 0 {
                        let Some(bits) = self.get_bits(input, 8) else { return Ok(Status::NeedsMoreInput) };
                        self.dist = bits;
                        self.state = State::StoredBitsWrite;
                    } else {
                        self.state = State::StoredCopy;
                    }
                }
                State::StoredBitsWrite => {
                    if *cur >= end {
                        return Ok(Status::HasMoreOutput);
                    }
                    out[*cur] = self.dist as u8;
                    *cur += 1;
                    self.counter -= 1;
                    self.state = State::StoredBits;
                }
                State::StoredCopy => {
                    if self.counter == 0 {
                        self.state = State::BlockEnd;
                        continue;
                    }
                    if *cur >= end {
                        return Ok(Status::HasMoreOutput);
                    }
                    if input.remaining() == 0 {
                        return Ok(Status::NeedsMoreInput);
                    }
                    let n = (end - *cur).min(input.remaining()).min(self.counter as usize);
                    out[*cur..*cur + n].copy_from_slice(&input.data[input.pos..input.pos + n]);
                    input.pos += n;
                    *cur += n;
                    self.counter -= n as u32;
                }
                State::TableSizes => {
                    while self.counter < 3 {
                        let width = [5, 5, 4][self.counter as usize];
                        let Some(bits) = self.get_bits(input, width) else { return Ok(Status::NeedsMoreInput) };
                        self.table_sizes[self.counter as usize] = bits + MIN_TABLE_SIZES[self.counter as usize];
                        self.counter += 1;
                    }
                    self.tables[2].code_size.fill(0);
                    self.counter = 0;
                    self.state = State::CodeSizes;
                }
                State::CodeSizes => {
                    while self.counter < self.table_sizes[2] {
                        let Some(bits) = self.get_bits(input, 3) else { return Ok(Status::NeedsMoreInput) };
                        self.tables[2].code_size[LENGTH_DEZIGZAG[self.counter as usize]] = bits as u8;
                        self.counter += 1;
                    }
                    self.table_sizes[2] = 19;
                    self.state = State::BuildTables;
                }
                State::BuildTables => {
                    if self.block_type < 0 {
                        self.state = State::Literals;
                        continue;
                    }
                    let t = self.block_type as usize;
                    if !self.build_table(t)? {
                        self.state = State::Failed;
                        continue;
                    }
                    if t == 2 {
                        self.counter = 0;
                        self.state = State::CodeLengths { fill: false };
                    } else {
                        self.block_type -= 1;
                    }
                }
                State::CodeLengths { fill } => {
                    let total = self.table_sizes[0] + self.table_sizes[1];
                    if self.counter >= total {
                        if self.counter != total {
                            self.state = State::Failed;
                            continue;
                        }
                        let (lit, dist) = (self.table_sizes[0] as usize, self.table_sizes[1] as usize);
                        let codes = &self.len_codes;
                        self.tables[0].code_size.get_mut(..lit).ok_or(Corrupt)?.copy_from_slice(&codes[..lit]);
                        self.tables[1]
                            .code_size
                            .get_mut(..dist)
                            .ok_or(Corrupt)?
                            .copy_from_slice(codes.get(lit..lit + dist).ok_or(Corrupt)?);
                        self.block_type -= 1;
                        self.state = State::BuildTables;
                        continue;
                    }
                    let Some(symbol) = self.huff_decode(input, 2, fill)? else {
                        self.state = State::CodeLengths { fill: true };
                        return Ok(Status::NeedsMoreInput);
                    };
                    self.state = State::CodeLengths { fill: false };
                    self.dist = symbol;
                    if symbol < 16 {
                        *self.len_codes.get_mut(self.counter as usize).ok_or(Corrupt)? = symbol as u8;
                        self.counter += 1;
                        continue;
                    }
                    if symbol == 16 && self.counter == 0 {
                        self.state = State::Failed;
                        continue;
                    }
                    self.num_extra = *[2, 3, 7].get((symbol - 16) as usize).ok_or(Corrupt)?;
                    self.state = State::CodeLengthExtra;
                }
                State::CodeLengthExtra => {
                    let Some(bits) = self.get_bits(input, self.num_extra) else {
                        return Ok(Status::NeedsMoreInput);
                    };
                    let count = bits + [3, 3, 11][(self.dist - 16) as usize];
                    let at = self.counter as usize;
                    let value = if self.dist == 16 { self.len_codes[at - 1] } else { 0 };
                    self.len_codes.get_mut(at..at + count as usize).ok_or(Corrupt)?.fill(value);
                    self.counter += count;
                    self.state = State::CodeLengths { fill: false };
                }
                State::Literals => {
                    if input.remaining() < 4 || end - *cur < 2 {
                        self.state = State::Literal { fill: false };
                        continue;
                    }
                    // The fast path: two symbols from a bit buffer refilled four bytes at a time.
                    if self.num_bits < 30 {
                        let word = u32::from_le_bytes([
                            input.data[input.pos],
                            input.data[input.pos + 1],
                            input.data[input.pos + 2],
                            input.data[input.pos + 3],
                        ]);
                        self.bit_buf |= u64::from(word) << self.num_bits;
                        input.pos += 4;
                        self.num_bits += 32;
                    }
                    let (first, code_len) = decode_symbol(&self.tables[0], self.bit_buf)?;
                    self.consume_bits(code_len.bits)?;
                    self.counter = first as u32;
                    if self.counter & 256 != 0 {
                        self.state = State::LengthExtra;
                        self.start_match();
                        continue;
                    }
                    let (second, code_len) = decode_symbol(&self.tables[0], self.bit_buf)?;
                    self.consume_bits(code_len.bits)?;
                    out[*cur] = self.counter as u8;
                    if second & 256 != 0 {
                        *cur += 1;
                        self.counter = second as u32;
                        self.state = State::LengthExtra;
                        self.start_match();
                        continue;
                    }
                    out[*cur + 1] = second as u8;
                    *cur += 2;
                }
                State::Literal { fill } => {
                    let Some(symbol) = self.huff_decode(input, 0, fill)? else {
                        self.state = State::Literal { fill: true };
                        return Ok(Status::NeedsMoreInput);
                    };
                    self.counter = symbol;
                    if symbol >= 256 {
                        self.state = State::LengthExtra;
                        self.start_match();
                    } else {
                        self.state = State::LiteralWrite;
                    }
                }
                State::LiteralWrite => {
                    if *cur >= end {
                        return Ok(Status::HasMoreOutput);
                    }
                    out[*cur] = self.counter as u8;
                    *cur += 1;
                    self.state = State::Literals;
                }
                State::LengthExtra => {
                    if self.num_extra != 0 {
                        let Some(bits) = self.get_bits(input, self.num_extra) else {
                            return Ok(Status::NeedsMoreInput);
                        };
                        self.counter += bits;
                    }
                    self.state = State::Distance { fill: false };
                }
                State::Distance { fill } => {
                    let Some(symbol) = self.huff_decode(input, 1, fill)? else {
                        self.state = State::Distance { fill: true };
                        return Ok(Status::NeedsMoreInput);
                    };
                    let index = symbol as usize;
                    self.num_extra = *DIST_EXTRA.get(index).ok_or(Corrupt)?;
                    self.dist = *DIST_BASE.get(index).ok_or(Corrupt)?;
                    self.state = State::DistanceExtra;
                }
                State::DistanceExtra => {
                    if self.num_extra != 0 {
                        let Some(bits) = self.get_bits(input, self.num_extra) else {
                            return Ok(Status::NeedsMoreInput);
                        };
                        self.dist += bits;
                    }
                    self.dist_from_out_buf_start = *cur;
                    let dist = self.dist as usize;
                    let src = self.dist_from_out_buf_start.wrapping_sub(dist) & mask;
                    let counter = self.counter as usize;
                    if (*cur).max(src) + counter > end {
                        self.state = State::CopySlow;
                        continue;
                    }
                    if counter == 0 {
                        // Codes 286 and 287: C copies three bytes all the same.
                        if end - *cur < 3 || end - src < 3 {
                            return Err(Corrupt);
                        }
                        for i in 0..3 {
                            out[*cur + i] = out[src + i];
                        }
                        *cur += 3;
                        self.counter = 0u32.wrapping_sub(3);
                    } else {
                        // Forward, byte by byte: what C's copies amount to, overlaps included.
                        for i in 0..counter {
                            out[*cur + i] = out[src + i];
                        }
                        *cur += counter;
                    }
                    self.state = State::Literals;
                }
                State::CopySlow => {
                    if self.counter == 0 {
                        self.counter = u32::MAX;
                        self.state = State::Literals;
                    } else {
                        self.counter -= 1;
                        self.state = State::CopySlowWrite;
                    }
                }
                State::CopySlowWrite => {
                    if *cur >= end {
                        return Ok(Status::HasMoreOutput);
                    }
                    let from = self.dist_from_out_buf_start.wrapping_sub(self.dist as usize) & mask;
                    out[*cur] = out[from];
                    *cur += 1;
                    self.dist_from_out_buf_start = self.dist_from_out_buf_start.wrapping_add(1);
                    self.state = State::CopySlow;
                }
                State::BlockEnd => {
                    if self.final_ & 1 == 0 {
                        self.state = State::BlockHeader;
                    } else {
                        self.align_to_byte();
                        self.counter = 0;
                        self.state = State::Adler;
                    }
                }
                State::Adler => {
                    while self.counter < 4 {
                        let byte = if self.num_bits != 0 {
                            match self.get_bits(input, 8) {
                                Some(bits) => bits,
                                None => return Ok(Status::NeedsMoreInput),
                            }
                        } else {
                            match input.next() {
                                Some(c) => u32::from(c),
                                None => return Ok(Status::NeedsMoreInput),
                            }
                        };
                        self.z_adler32 = (self.z_adler32 << 8) | byte;
                        self.counter += 1;
                    }
                    self.state = State::Done;
                }
                State::Done => return Ok(Status::Done),
                State::Failed => return Ok(Status::Failed),
            }
        }
    }

    /// After a length symbol in `counter`: the end of the block, or the base and extra bits
    /// of the length.
    fn start_match(&mut self) {
        self.counter &= 511;
        if self.counter == 256 {
            self.state = State::BlockEnd;
            return;
        }
        let index = (self.counter - 257) as usize;
        // Symbols of table 0 are below 288, so the index is below 31.
        self.num_extra = LENGTH_EXTRA.get(index).copied().unwrap_or(0);
        self.counter = LENGTH_BASE.get(index).copied().unwrap_or(0);
    }
}

/// How many bits a decoded symbol took, and whether it came from the fast lookup (whose
/// entries carry the code length above bit 9).
struct CodeLen {
    bits: u32,
    masked: bool,
}

/// The symbol at the bottom of `bit_buf`: fast lookup, else the tree. The lookup's value is
/// returned whole, as the fast path of C uses it.
fn decode_symbol(table: &HuffTable, bit_buf: u64) -> Result<(i32, CodeLen), Corrupt> {
    let mut temp = i32::from(table.look_up[(bit_buf & (FAST_LOOKUP_SIZE as u64 - 1)) as usize]);
    if temp >= 0 {
        return Ok((temp, CodeLen { bits: (temp >> 9) as u32, masked: true }));
    }
    let mut code_len = FAST_LOOKUP_BITS;
    loop {
        // Tree depth is bounded by the 15-bit code sizes; checked all the same.
        if code_len >= 64 {
            return Err(Corrupt);
        }
        temp = table.node(!temp + ((bit_buf >> code_len) & 1) as i32)?;
        code_len += 1;
        if temp >= 0 {
            return Ok((temp, CodeLen { bits: code_len, masked: false }));
        }
    }
}

/// Adler-32 of `data` continued from `adler`.
fn adler32(adler: u32, data: &[u8]) -> u32 {
    let (mut s1, mut s2) = (adler & 0xFFFF, adler >> 16);
    for block in data.chunks(5552) {
        for &byte in block {
            s1 += u32::from(byte);
            s2 += s1;
        }
        s1 %= 65521;
        s2 %= 65521;
    }
    (s2 << 16) + s1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inflates a zlib stream fed `step` bytes at a time, as pngle does, flushing the
    /// dictionary when it is full or the stream is done.
    fn inflate(stream: &[u8], step: usize) -> Result<Vec<u8>, Status> {
        let mut inflater = Inflater::new();
        let mut dict = vec![0u8; DICT_SIZE];
        let (mut out, mut pos, mut at) = (Vec::new(), 0usize, 0usize);
        loop {
            let chunk = &stream[at..at.saturating_add(step).min(stream.len())];
            let (status, taken, written) = inflater.decompress(chunk, &mut dict, pos);
            if status.is_error() {
                return Err(status);
            }
            pos += written;
            at += taken;
            if status == Status::Done || pos == DICT_SIZE {
                out.extend_from_slice(&dict[..pos]);
                pos = 0;
            }
            if status == Status::Done {
                return Ok(out);
            }
            if taken == 0 && written == 0 && at >= stream.len() {
                return Err(Status::NeedsMoreInput);
            }
        }
    }

    /// A zlib stream of stored blocks.
    fn stored(data: &[u8]) -> Vec<u8> {
        let mut stream = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = data.chunks(65535).collect();
        for (i, block) in blocks.iter().enumerate() {
            stream.push(u8::from(i + 1 == blocks.len()));
            let len = block.len() as u16;
            stream.extend_from_slice(&len.to_le_bytes());
            stream.extend_from_slice(&(!len).to_le_bytes());
            stream.extend_from_slice(block);
        }
        stream.extend_from_slice(&adler32(1, data).to_be_bytes());
        stream
    }

    #[test]
    fn stored_blocks_come_out_as_they_went_in() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        for step in [1, 3, 1000, usize::MAX] {
            assert_eq!(inflate(&stored(&data), step).unwrap(), data, "step {step}");
        }
    }

    #[test]
    fn fixed_huffman_with_matches() {
        // zlib.compress(b"abcabcabcabcabcabc hello hello hello", 9)
        let stream = [
            0x78, 0xda, 0x4b, 0x4c, 0x4a, 0x4e, 0x44, 0x45, 0x0a, 0x19, 0xa9, 0x39, 0x39, 0xf9, 0xc8, 0x24, 0x00, 0xf9,
            0xf3, 0x0d, 0x81,
        ];
        let expected = b"abcabcabcabcabcabc hello hello hello";
        for step in [1, 2, 5, usize::MAX] {
            assert_eq!(inflate(&stream, step).unwrap(), expected, "step {step}");
        }
    }

    #[test]
    fn a_wrong_checksum_or_header_fails() {
        let mut stream = stored(b"some bytes");
        let last = stream.len() - 1;
        stream[last] ^= 1;
        assert_eq!(inflate(&stream, usize::MAX), Err(Status::Adler32Mismatch));
        assert_eq!(inflate(&[0x78, 0x00], usize::MAX), Err(Status::Failed), "header check");
        assert_eq!(inflate(&[0x88, 0x1c], usize::MAX), Err(Status::Failed), "window above 32 KiB");
        assert_eq!(inflate(&[0x78, 0x01, 0x07], usize::MAX), Err(Status::Failed), "block type 3");
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x1234_5678u32;
        for _ in 0..2000 {
            let mut stream = vec![0x78, 0x9c];
            for _ in 0..200 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                stream.push((seed >> 16) as u8);
            }
            let _ = inflate(&stream, 7);
        }
    }
}
