#[derive(Clone)]
pub(crate) struct ArithmeticDecoder<'a> {
    input: Input<'a>,
    // The inverted C register of T.800 Annex C, with Chigh in the upper 16 bits.
    c: u64,
    // The number of bits in `c` below Chigh that are filled. A renormalization uses up to 15.
    shift_count: u32,
    // How far A can shrink before it falls below 0x8000 or reaches Chigh.
    slack: i32,
    limit: u32,
}

impl<'a> ArithmeticDecoder<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        let mut input = Input {
            data,
            is_after_ff: false,
        };
        let first = input.next();
        let (input, c, shift_count) = input.refill(u64::from(!first) << 48, 0);

        let mut decoder = Self {
            input,
            c: c << 7,
            shift_count: shift_count - 7,
            slack: 0,
            limit: 0,
        };

        decoder.set_a(0x8000);
        decoder
    }

    #[inline(always)]
    pub(crate) fn read_bit(&mut self, context: &mut ArithmeticDecoderContext) -> u32 {
        let slack = self.slack - context.qe() as i32;

        if slack >= 0 {
            self.slack = slack;
            return context.mps();
        }

        let entry = context.0;
        let qe = context.qe();
        let a = (self.slack + self.limit as i32) as u32 - qe;
        let is_lower = (self.c >> 48) as u32 >= a;

        if is_lower {
            self.c -= u64::from(a) << 48;
        }

        let is_lps = (a < qe) ^ is_lower;
        let bit = context.mps() ^ u32::from(is_lps);
        let a = if is_lower { qe } else { a };
        let shift = a.leading_zeros() - 16;
        let next = if is_lps { entry >> 24 } else { entry >> 16 } as u8;

        context.0 = QE_TABLE[next as usize];
        self.c <<= shift;
        self.shift_count -= shift;

        if self.shift_count < 16 {
            (self.input, self.c, self.shift_count) = self.input.refill(self.c, self.shift_count);
        }

        self.set_a(a << shift);
        bit
    }

    #[inline(always)]
    fn set_a(&mut self, a: u32) {
        self.limit = ((self.c >> 48) as u32 + 1).max(0x8000);
        self.slack = a as i32 - self.limit as i32;
    }
}

// The entry of `QE_TABLE` for the current state.
#[derive(Copy, Clone)]
pub(crate) struct ArithmeticDecoderContext(u32);

impl ArithmeticDecoderContext {
    pub(crate) const fn new(index: u8) -> Self {
        Self(QE_TABLE[2 * index as usize])
    }

    #[inline(always)]
    fn qe(self) -> u32 {
        self.0 & 0xFFFF
    }

    #[inline(always)]
    fn mps(self) -> u32 {
        (self.0 >> 16) & 1
    }
}

#[derive(Copy, Clone)]
struct Input<'a> {
    data: &'a [u8],
    is_after_ff: bool,
}

impl Input<'_> {
    fn next(&mut self) -> u8 {
        let byte = self.data.split_off_first().copied().unwrap_or(0xFF);
        self.is_after_ff = byte == 0xFF;
        byte
    }

    // Takes and returns the registers by value to keep them out of memory.
    #[cold]
    #[inline(never)]
    fn refill(mut self, mut c: u64, mut shift_count: u32) -> (Self, u64, u32) {
        while shift_count <= 40 {
            let is_at_marker = self.is_after_ff && self.data.first().is_none_or(|b| *b > 0x8F);

            if is_at_marker {
                return (self, c, 48);
            }

            let bits = if self.is_after_ff { 7 } else { 8 };
            let byte = self.next();
            shift_count += bits;
            // The highest bit after 0xFF is a carry, so the bytes have to be subtracted.
            let ones = (1_u64 << bits) - 1;
            c = c.wrapping_add(ones.wrapping_sub(u64::from(byte)) << (48 - shift_count));
        }

        (self, c, shift_count)
    }
}

// T.800 Table C.2: Qe, the next state after an MPS and after an LPS, and whether an LPS switches the MPS.
#[rustfmt::skip]
const STATES: [(u16, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true),
    (0x3401, 2, 6, false),
    (0x1801, 3, 9, false),
    (0x0AC1, 4, 12, false),
    (0x0521, 5, 29, false),
    (0x0221, 38, 33, false),
    (0x5601, 7, 6, true),
    (0x5401, 8, 14, false),
    (0x4801, 9, 14, false),
    (0x3801, 10, 14, false),
    (0x3001, 11, 17, false),
    (0x2401, 12, 18, false),
    (0x1C01, 13, 20, false),
    (0x1601, 29, 21, false),
    (0x5601, 15, 14, true),
    (0x5401, 16, 14, false),
    (0x5101, 17, 15, false),
    (0x4801, 18, 16, false),
    (0x3801, 19, 17, false),
    (0x3401, 20, 18, false),
    (0x3001, 21, 19, false),
    (0x2801, 22, 19, false),
    (0x2401, 23, 20, false),
    (0x2201, 24, 21, false),
    (0x1C01, 25, 22, false),
    (0x1801, 26, 23, false),
    (0x1601, 27, 24, false),
    (0x1401, 28, 25, false),
    (0x1201, 29, 26, false),
    (0x1101, 30, 27, false),
    (0x0AC1, 31, 28, false),
    (0x09C1, 32, 29, false),
    (0x08A1, 33, 30, false),
    (0x0521, 34, 31, false),
    (0x0441, 35, 32, false),
    (0x02A1, 36, 33, false),
    (0x0221, 37, 34, false),
    (0x0141, 38, 35, false),
    (0x0111, 39, 36, false),
    (0x0085, 40, 37, false),
    (0x0049, 41, 38, false),
    (0x0025, 42, 39, false),
    (0x0015, 43, 40, false),
    (0x0009, 44, 41, false),
    (0x0005, 45, 42, false),
    (0x0001, 45, 43, false),
    (0x5601, 46, 46, false),
];

// Packed as `qe | (after_mps << 16) | (after_lps << 24)`. The lowest bit of the next states is the MPS.
static QE_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut index = 0;

    while index < 2 * STATES.len() {
        let (qe, after_mps, after_lps, switch) = STATES[index / 2];
        let mps = (index % 2) as u8;
        let after_mps = (after_mps << 1) | mps;
        let after_lps = (after_lps << 1) | (mps ^ switch as u8);
        table[index] = qe as u32 | ((after_mps as u32) << 16) | ((after_lps as u32) << 24);
        index += 1;
    }

    table
};
