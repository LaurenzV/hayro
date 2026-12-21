// Encoders may trim trailing 0xFF 0x7F pairs, so valid data can hit the end marker many times.
const MAX_MARKERS: u32 = 65_536;

#[rustfmt::skip]
const RAW_QE_TABLE: [(u16, u8, u8, bool); 47] = [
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

// Packed as `qe | (next_mps << 16) | (next_lps << 24)`, where bit 0 of `next_mps` is `mps`.
static QE_TABLE: [u32; 256] = {
    let mut table = [0x5601_u32; 256];
    let mut i = 0;

    while i < 47 {
        let (qe, nmps, nlps, switch) = RAW_QE_TABLE[i];
        let mut mps = 0_u8;

        while mps < 2 {
            let state = (i << 1) | (mps as usize);
            let next_mps = (nmps << 1) | mps;
            let next_lps = (nlps << 1) | (mps ^ (switch as u8));
            table[state] = (qe as u32) | ((next_mps as u32) << 16) | ((next_lps as u32) << 24);
            mps += 1;
        }

        i += 1;
    }

    table
};

#[derive(Clone, Copy)]
pub(crate) struct ArithmeticRegisters {
    c: u64,
    slack: i32,
    limit: u32,
    shift_count: u32,
}

#[derive(Clone)]
pub(crate) struct ArithmeticStream<'a> {
    data: &'a [u8],
    pos: u32,
    markers_seen: u32,
    prev_is_ff: bool,
}

#[derive(Clone)]
pub(crate) struct ArithmeticDecoder<'a> {
    regs: ArithmeticRegisters,
    stream: ArithmeticStream<'a>,
}

impl<'a> ArithmeticDecoder<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        let mut decoder = Self {
            regs: ArithmeticRegisters {
                c: 0,
                slack: 0,
                limit: 0x8000,
                shift_count: 0,
            },
            stream: ArithmeticStream {
                data,
                pos: 0,
                markers_seen: 0,
                prev_is_ff: false,
            },
        };

        decoder.initialize();

        decoder
    }

    #[inline(always)]
    pub(crate) fn split(&mut self) -> (ArithmeticRegisters, &mut ArithmeticStream<'a>) {
        (self.regs, &mut self.stream)
    }

    #[inline(always)]
    pub(crate) fn merge(&mut self, regs: ArithmeticRegisters) {
        self.regs = regs;
    }

    #[inline(always)]
    pub(crate) fn is_exhausted(&self) -> bool {
        self.stream.is_exhausted()
    }

    #[inline(always)]
    pub(crate) fn read_bit(&mut self, context: &mut ArithmeticDecoderContext) -> u32 {
        self.regs.read_bit(&mut self.stream, context)
    }

    fn initialize(&mut self) {
        let b0 = self.stream.data.first().copied().unwrap_or(0xFF);
        let c0 = u64::from(b0 ^ 0xFF) << 48;
        self.stream.prev_is_ff = b0 == 0xFF;
        self.stream.pos = u32::from(!self.stream.data.is_empty());

        let (c, ct) = self.stream.read_byte_at_zero(c0);
        let (c, ct) = self.stream.refill(c << 7, ct - 7);
        self.regs.c = c;
        self.regs.shift_count = ct;
        self.regs.update_limit_and_slack(0x8000);
    }
}

impl ArithmeticRegisters {
    // Decodes `count` MPS at once if none would renormalize; otherwise decodes nothing and returns false.
    #[inline(always)]
    pub(crate) fn decode_mps_run(&mut self, context: ArithmeticDecoderContext, count: u32) -> bool {
        let total_qe = (context.qe() * count) as i32;

        if self.slack >= total_qe {
            self.slack -= total_qe;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    pub(crate) fn read_bit_pair(
        &mut self,
        stream: &mut ArithmeticStream<'_>,
        contexts: &mut [ArithmeticDecoderContext],
        ctx0: usize,
        ctx1: [usize; 2],
    ) -> u32 {
        let s0 = contexts[ctx0];
        let s1_0 = contexts[ctx1[0]];
        let s1_1 = contexts[ctx1[1]];
        let p0 = s0.mps();

        // Checking against the smaller Qe first lets both candidate contexts load in parallel.
        if self.slack >= (s0.qe() + s1_0.qe().min(s1_1.qe())) as i32 {
            let s1 = core::hint::select_unpredictable(p0 == 0, s1_0, s1_1);
            let next = self.slack - (s0.qe() + s1.qe()) as i32;

            if next >= 0 {
                self.slack = next;
                return (p0 << 1) | s1.mps();
            }
        }

        self.read_bit_pair_slow(stream, contexts, ctx0, ctx1)
    }

    #[cold]
    #[inline(always)]
    fn read_bit_pair_slow(
        &mut self,
        stream: &mut ArithmeticStream<'_>,
        contexts: &mut [ArithmeticDecoderContext],
        ctx0: usize,
        ctx1: [usize; 2],
    ) -> u32 {
        let a = self.a();
        let (a, p0) = self.decode(stream, a, &mut contexts[ctx0]);
        let (a, p1) = self.decode(stream, a, &mut contexts[ctx1[p0 as usize]]);
        self.update_limit_and_slack(a);
        (p0 << 1) | p1
    }

    #[inline(always)]
    pub(crate) fn read_bit(
        &mut self,
        stream: &mut ArithmeticStream<'_>,
        context: &mut ArithmeticDecoderContext,
    ) -> u32 {
        let next_slack = self.slack - context.qe() as i32;

        if next_slack >= 0 {
            self.slack = next_slack;
            return context.mps();
        }

        let (a, d) = self.decode(stream, self.a(), context);
        self.update_limit_and_slack(a);
        d
    }

    #[inline(always)]
    fn a(&self) -> u32 {
        (self.slack + self.limit as i32) as u32
    }

    // Leaves `slack` and `limit` stale, so consecutive calls only update them once.
    #[inline(always)]
    fn decode(
        &mut self,
        stream: &mut ArithmeticStream<'_>,
        a: u32,
        context: &mut ArithmeticDecoderContext,
    ) -> (u32, u32) {
        let entry = context.0;
        let qe = entry & 0xFFFF;
        let a_sub = a - qe;
        let lps_region = (self.c >> 48) as u32 >= a_sub;

        if lps_region {
            self.c -= u64::from(a_sub) << 48;
        }

        let a_new = if lps_region { qe } else { a_sub };
        let is_lps_out = (a_sub < qe) ^ lps_region;
        let d = context.mps() ^ u32::from(is_lps_out);
        let s = a_new.leading_zeros() - 16;

        let next_state = if is_lps_out { entry >> 24 } else { entry >> 16 } as u8;
        let next_entry = QE_TABLE[next_state as usize];
        // A select rather than an early return, which mispredicts in `read_bit_pair_slow`.
        context.0 = if s != 0 { next_entry } else { entry };

        if s <= self.shift_count {
            self.c <<= s;
            self.shift_count -= s;

            if self.shift_count < 16 {
                (self.c, self.shift_count) = stream.refill(self.c, self.shift_count);
            }

            (a_new << s, d)
        } else {
            let a;
            (self.c, self.shift_count, a) =
                stream.renormalize_slow(self.c, self.shift_count, a_new);
            (a, d)
        }
    }

    #[inline(always)]
    fn update_limit_and_slack(&mut self, a: u32) {
        let limit = (((self.c >> 48) as u32) + 1).max(0x8000);
        self.limit = limit;
        self.slack = a as i32 - limit as i32;
    }
}

impl ArithmeticStream<'_> {
    #[inline(always)]
    pub(crate) fn is_exhausted(&self) -> bool {
        self.markers_seen > MAX_MARKERS
    }

    #[cold]
    #[inline(never)]
    fn renormalize_slow(&mut self, mut c: u64, mut ct: u32, mut a: u32) -> (u64, u32, u32) {
        while a & 0x8000 == 0 {
            if ct == 0 {
                (c, ct) = self.read_byte_at_zero(c);
            }

            let shifts_needed = a.leading_zeros() - 16;
            let batch = shifts_needed.min(ct);
            a <<= batch;
            c <<= batch;
            ct -= batch;
        }

        if ct < 16 {
            (c, ct) = self.refill(c, ct);
        }

        (c, ct, a)
    }

    fn read_byte_at_zero(&mut self, mut c: u64) -> (u64, u32) {
        let pos = self.pos as usize;

        if self.prev_is_ff {
            let b1 = self.data.get(pos).copied().unwrap_or(0xFF);

            if b1 > 0x8F {
                self.markers_seen = self.markers_seen.saturating_add(1);
                (c, 8)
            } else {
                self.pos = self.pos.wrapping_add(1);
                self.prev_is_ff = false;
                let delta = 0xFE00_i64 - (i64::from(b1) << 9);
                c = c.wrapping_add((delta << 32) as u64);
                (c, 7)
            }
        } else {
            let b = self.data.get(pos).copied().unwrap_or(0xFF);
            self.pos = self.pos.wrapping_add(u32::from(pos < self.data.len()));
            self.prev_is_ff = b == 0xFF;
            c |= u64::from(!b) << 40;
            (c, 8)
        }
    }

    #[cold]
    #[inline(never)]
    fn refill(&mut self, mut c: u64, mut ct: u32) -> (u64, u32) {
        if !self.prev_is_ff {
            let pos = self.pos as usize;

            if let Some(chunk) = self.data.get(pos..pos + 4) {
                let word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let inv = !word;
                let has_ff = (inv.wrapping_sub(0x0101_0101) & !inv & 0x8080_8080) != 0;

                if !has_ff {
                    c |= u64::from(inv) << (16 - ct);
                    self.pos += 4;
                    return (c, ct + 32);
                }
            }
        }

        while ct < 16 {
            let pos = self.pos as usize;

            if self.prev_is_ff {
                let b1 = self.data.get(pos).copied().unwrap_or(0xFF);

                if b1 > 0x8F {
                    ct += 8;
                    self.markers_seen = self.markers_seen.saturating_add(1);
                } else if b1 >= 0x80 {
                    // Values 0x80..=0x8F borrow into bit 48, so defer until `ct == 0`.
                    if ct == 0 {
                        self.pos = self.pos.wrapping_add(1);
                        self.prev_is_ff = false;
                        let delta = 0xFE00_i64 - (i64::from(b1) << 9);
                        c = c.wrapping_add((delta << 32) as u64);
                        ct = 7;
                    } else {
                        break;
                    }
                } else {
                    self.pos = self.pos.wrapping_add(1);
                    self.prev_is_ff = false;
                    let delta = (0xFE00_u64) - (u64::from(b1) << 9);
                    c |= delta << (32 - ct);
                    ct += 7;
                }
            } else {
                let b = self.data.get(pos).copied().unwrap_or(0xFF);
                self.pos = self.pos.wrapping_add(u32::from(pos < self.data.len()));
                self.prev_is_ff = b == 0xFF;
                c |= u64::from(!b) << (40 - ct);
                ct += 8;
            }
        }

        (c, ct)
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct ArithmeticDecoderContext(u32);

impl Default for ArithmeticDecoderContext {
    #[inline(always)]
    fn default() -> Self {
        Self(QE_TABLE[0])
    }
}

impl ArithmeticDecoderContext {
    #[inline(always)]
    pub(crate) fn qe(self) -> u32 {
        self.0 & 0xFFFF
    }

    #[inline(always)]
    pub(crate) fn mps(self) -> u32 {
        (self.0 >> 16) & 1
    }
}
