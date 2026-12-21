use super::{
    AdaptiveTemplatePixel, RefinementConfig, RefinementTemplate, RegionSegmentInfo,
    parse_region_segment_info,
};
use crate::DecodeState;
use crate::arithmetic_decoder::{
    ArithmeticDecoder, ArithmeticDecoderContext, ArithmeticRegisters, ArithmeticStream,
};
use crate::bitmap::{Bitmap, MAX_DIMENSION, WORD_BITS, WORD_SHIFT, Word};
use crate::cancel::{Cancel, row_mask};
use crate::decode::generic::ContextGatherer;
use crate::error::{FormatError, OverflowError, ParseError, RegionError, Result, bail};
use crate::reader::Reader;

pub(crate) fn decode(
    header: &GenericRefinementRegionHeader<'_>,
    reference: &Bitmap,
    region: &mut Bitmap,
    ctx: &mut DecodeState<'_>,
) -> Result<()> {
    let data = header.data;

    if header.region_info.width > reference.width || header.region_info.height > reference.height {
        bail!(RegionError::InvalidDimension);
    }

    let reference_dx = i32::try_from(reference.x_location)
        .ok()
        .and_then(|r: i32| {
            i32::try_from(header.region_info.x_location)
                .ok()
                .and_then(|h| r.checked_sub(h))
        })
        .ok_or(OverflowError::ReferenceOffset)?;
    let reference_dy = i32::try_from(reference.y_location)
        .ok()
        .and_then(|r: i32| {
            i32::try_from(header.region_info.y_location)
                .ok()
                .and_then(|h| r.checked_sub(h))
        })
        .ok_or(OverflowError::ReferenceOffset)?;

    let mut decoder = ArithmeticDecoder::new(data);
    let num_context_bits = header.refinement.template.context_bits();
    ctx.contexts.clear();
    ctx.contexts
        .resize(1 << num_context_bits, ArithmeticDecoderContext::default());

    decode_bitmap(
        &mut decoder,
        ctx.contexts,
        region,
        reference,
        reference_dx,
        reference_dy,
        &header.refinement,
        header.tpgron,
        ctx.cancel,
    )?;

    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct GenericRefinementRegionHeader<'a> {
    pub(crate) region_info: RegionSegmentInfo,
    pub(crate) refinement: RefinementConfig,
    pub(crate) tpgron: bool,
    pub(crate) data: &'a [u8],
}

pub(crate) fn parse<'a>(
    reader: &mut Reader<'a>,
    strict: bool,
) -> Result<GenericRefinementRegionHeader<'a>> {
    let region_info = parse_region_segment_info(reader, strict)?;
    let flags = reader.read_byte().ok_or(ParseError::UnexpectedEof)?;

    if strict && flags & 0xFC != 0 {
        bail!(FormatError::ReservedBits);
    }

    let tpgron = flags & 0x02 != 0;
    let refinement = RefinementConfig::parse(reader, RefinementTemplate::from_byte(flags))?;
    let data = reader.tail().ok_or(ParseError::UnexpectedEof)?;

    Ok(GenericRefinementRegionHeader {
        region_info,
        refinement,
        tpgron,
        data,
    })
}

// Larger offsets put all reference pixels outside the bitmap; clamping keeps coordinates in `i32`.
const MAX_OFFSET: i32 = 4 * MAX_DIMENSION as i32;

pub(crate) fn decode_bitmap(
    decoder: &mut ArithmeticDecoder<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    region: &mut Bitmap,
    reference: &Bitmap,
    reference_dx: i32,
    reference_dy: i32,
    config: &RefinementConfig,
    tpgron: bool,
    cancel: Cancel<'_>,
) -> Result<()> {
    const NOMINAL_AT_PIXELS: [AdaptiveTemplatePixel; 2] =
        [AdaptiveTemplatePixel { x: -1, y: -1 }; 2];

    let dx = reference_dx.clamp(-MAX_OFFSET, MAX_OFFSET);
    let dy = reference_dy.clamp(-MAX_OFFSET, MAX_OFFSET);

    if config.template == RefinementTemplate::Template0 && config.at_pixels != NOMINAL_AT_PIXELS {
        return decode_custom(
            decoder, contexts, region, reference, dx, dy, config, tpgron, cancel,
        );
    }

    let (mut regs, stream) = decoder.split();
    let result = match config.template {
        RefinementTemplate::Template0 => decode_default::<8192>(
            &mut regs, stream, contexts, region, reference, dx, dy, tpgron, TEMPLATE0, cancel,
        ),
        RefinementTemplate::Template1 => decode_default::<1024>(
            &mut regs, stream, contexts, region, reference, dx, dy, tpgron, TEMPLATE1, cancel,
        ),
    };
    decoder.merge(regs);

    result
}

fn decode_custom(
    decoder: &mut ArithmeticDecoder<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    region: &mut Bitmap,
    reference: &Bitmap,
    reference_dx: i32,
    reference_dy: i32,
    config: &RefinementConfig,
    tpgron: bool,
    cancel: Cancel<'_>,
) -> Result<()> {
    let mut gatherer = RefinementContextGatherer::new(config, reference_dx, reference_dy);
    let sltp_context: usize = 0b0000000010000;
    let width = region.width;
    let height = region.height;
    let mut ltp = false;
    let check_mask = row_mask(width);

    for y in 0..height {
        if decoder.is_exhausted() {
            bail!(ParseError::UnexpectedEof);
        }

        if y & check_mask == check_mask {
            cancel.check()?;
        }

        if tpgron {
            let sltp = decoder.read_bit(&mut contexts[sltp_context]);
            ltp = ltp != (sltp != 0);
        }

        gatherer.start_row(region, reference, y);

        if !ltp {
            for x in 0..width {
                gatherer.maybe_reload_buffers(region, reference, x);
                let context = gatherer.gather_template0_custom(region, reference, x) as usize;
                let pixel = decoder.read_bit(&mut contexts[context]);
                let value = pixel as u8;

                if value != 0 {
                    region.set_pixel(x, y, value);
                    gatherer.update_current_row(x, value);
                }
            }
        } else {
            for x in 0..width {
                gatherer.maybe_reload_buffers(region, reference, x);
                let context = gatherer.gather_template0_custom(region, reference, x) as usize;

                if gatherer.tpgr_all_same(x) {
                    let val = gatherer.ref_center_pixel(x);

                    if val != 0 {
                        region.set_pixel(x, y, val);
                        gatherer.update_current_row(x, val);
                    }
                } else {
                    let pixel = decoder.read_bit(&mut contexts[context]);
                    let value = pixel as u8;

                    if value != 0 {
                        region.set_pixel(x, y, value);
                        gatherer.update_current_row(x, value);
                    }
                }
            }
        }
    }

    Ok(())
}

#[derive(Clone, Copy)]
struct DefaultTemplate {
    reg_m1: RowWindow,
    ref_m1: RowWindow,
    ref_cur: RowWindow,
    ref_p1: RowWindow,
    cur_bit: u32,
    sltp_context: usize,
}

const TEMPLATE0: DefaultTemplate = DefaultTemplate {
    reg_m1: RowWindow::new(0x1C00, 11),
    ref_m1: RowWindow::new(0x01C0, 7),
    ref_cur: RowWindow::new(0x0038, 4),
    ref_p1: RowWindow::new(0x0007, 1),
    cur_bit: 9,
    sltp_context: 0b0000000010000,
};

const TEMPLATE1: DefaultTemplate = DefaultTemplate {
    reg_m1: RowWindow::new(0x0380, 8),
    ref_m1: RowWindow::new(0x0020, 5),
    ref_cur: RowWindow::new(0x001C, 3),
    ref_p1: RowWindow::new(0x0003, 1),
    cur_bit: 6,
    sltp_context: 0b0000001000,
};

// `center` is the context bit of the row's pixel in the current column.
#[derive(Clone, Copy)]
struct RowWindow {
    mask: u32,
    center: u32,
}

impl RowWindow {
    const fn new(mask: u32, center: u32) -> Self {
        Self { mask, center }
    }

    #[inline(always)]
    fn bits(self, window: u64) -> u32 {
        ((window >> (62 - self.center)) as u32) & self.mask
    }
}

// The row windows hold the pixel in the current column at bit 62.
#[derive(Clone, Copy)]
struct Neighborhood {
    reg_m1: u64,
    ref_m1: u64,
    ref_cur: u64,
    ref_p1: u64,
    cur: Word,
}

impl DefaultTemplate {
    #[inline(always)]
    fn context(self, n: Neighborhood) -> usize {
        (self.reg_m1.bits(n.reg_m1)
            | self.ref_m1.bits(n.ref_m1)
            | self.ref_cur.bits(n.ref_cur)
            | self.ref_p1.bits(n.ref_p1)
            | ((n.cur & 1) << self.cur_bit)) as usize
    }
}

impl Neighborhood {
    #[inline(always)]
    fn push(&mut self, pixels: u32, count: u32) {
        self.reg_m1 <<= count;
        self.ref_m1 <<= count;
        self.ref_cur <<= count;
        self.ref_p1 <<= count;
        self.cur = (self.cur << count) | pixels;
    }
}

#[inline(always)]
fn decode_default<const N: usize>(
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    region: &mut Bitmap,
    reference: &Bitmap,
    dx: i32,
    dy: i32,
    tpgron: bool,
    t: DefaultTemplate,
    cancel: Cancel<'_>,
) -> Result<()> {
    let contexts: &mut [ArithmeticDecoderContext; N] = (&mut contexts[..N]).try_into().unwrap();
    let width = region.width;
    let stride = region.stride as usize;
    let full_words = (width / WORD_BITS) as usize;
    let rem_bits = width % WORD_BITS;
    let check_mask = row_mask(width);
    let mut ltp = false;

    for y in 0..region.height as i32 {
        if stream.is_exhausted() {
            bail!(ParseError::UnexpectedEof);
        }

        if y as u32 & check_mask == check_mask {
            cancel.check()?;
        }

        if tpgron {
            ltp ^= regs.read_bit(stream, &mut contexts[t.sltp_context]) != 0;
        }

        let ry = y - dy;
        let mut cur = 0;

        for w in 0..stride {
            let pixels = if w < full_words { WORD_BITS } else { rem_bits };
            let x = w as i32 * WORD_BITS as i32;
            let ref_m1 = load_window(reference, ry - 1, x - dx);
            let ref_cur = load_window(reference, ry, x - dx);
            let ref_p1 = load_window(reference, ry + 1, x - dx);
            let mut n = Neighborhood {
                reg_m1: load_window(region, y - 1, x) << 30,
                ref_m1: ref_m1 << 30,
                ref_cur: ref_cur << 30,
                ref_p1: ref_p1 << 30,
                cur,
            };

            if ltp {
                let typical = typical_pixels(ref_m1, ref_cur, ref_p1);

                if pixels == WORD_BITS && typical == Word::MAX {
                    n.cur = (ref_cur >> 1) as Word;
                } else {
                    for i in 0..pixels {
                        if (typical << i) as i32 >= 0 {
                            decode_bit(regs, stream, contexts, t, &mut n);
                        } else {
                            n.push(((n.ref_cur >> 62) & 1) as u32, 1);
                        }
                    }
                }
            } else {
                decode_word(regs, stream, contexts, t, &mut n, pixels);
            }

            cur = n.cur;
            region.data[y as usize * stride + w] = cur << (WORD_BITS - pixels);
        }
    }

    Ok(())
}

#[inline(always)]
fn decode_word<const N: usize>(
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext; N],
    t: DefaultTemplate,
    n: &mut Neighborhood,
    pixels: u32,
) {
    let blank = n.cur & 1 == 0
        && (n.reg_m1 | n.ref_m1 | n.ref_cur | n.ref_p1) == 0
        && contexts[0].mps() == 0;

    if blank && regs.decode_mps_run(contexts[0], pixels) {
        n.cur = 0;
        return;
    }

    for _ in 0..pixels / 2 {
        decode_pair(regs, stream, contexts, t, n);
    }

    if pixels & 1 != 0 {
        decode_bit(regs, stream, contexts, t, n);
    }
}

#[inline(always)]
fn decode_pair<const N: usize>(
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext; N],
    t: DefaultTemplate,
    n: &mut Neighborhood,
) {
    let ctx0 = t.context(*n);
    let mut next = *n;
    next.push(0, 1);
    let base1 = t.context(next);
    let bits = regs.read_bit_pair(stream, contexts, ctx0, [base1, base1 | 1 << t.cur_bit]);
    n.push(bits, 2);
}

#[inline(always)]
fn decode_bit<const N: usize>(
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext; N],
    t: DefaultTemplate,
    n: &mut Neighborhood,
) {
    let ctx = t.context(*n);
    n.push(regs.read_bit(stream, &mut contexts[ctx]), 1);
}

// The 34 pixels of `row` starting one left of `x`, in the low bits.
#[inline(always)]
fn load_window(bitmap: &Bitmap, row: i32, x: i32) -> u64 {
    if row < 0 || row >= bitmap.height as i32 {
        return 0;
    }

    let stride = bitmap.stride as usize;
    let row_start = row as usize * stride;

    if stride == 1 {
        let word = u64::from(bitmap.data[row_start]);
        let window = if x >= -1 {
            word.unbounded_shl((x + 1) as u32)
        } else {
            word.unbounded_shr((-x - 1) as u32)
        };

        return window & ((1 << 34) - 1);
    }

    let word = |i: i32| {
        if i >= 0 && (i as usize) < stride {
            u64::from(bitmap.data[row_start + i as usize])
        } else {
            0
        }
    };

    let start = x - 1;
    let (w, bit) = (start >> 5, start & 31);
    let words = (word(w) << 32) | word(w + 1);
    let window = if bit <= 30 {
        words >> (30 - bit)
    } else {
        (words << 1) | (word(w + 2) >> 31)
    };

    window & ((1 << 34) - 1)
}

// Marks the pixels whose 3x3 reference neighborhood has a single color.
#[inline(always)]
fn typical_pixels(m1: u64, cur: u64, p1: u64) -> Word {
    let rows = [m1, cur, p1];
    let any = rows.iter().fold(0, |acc, r| acc | (r >> 1) | r | (r << 1));
    let all = rows
        .iter()
        .fold(u64::MAX, |acc, r| acc & (r >> 1) & r & (r << 1));

    ((!any | all) >> 1) as Word
}

const SHIFT_MASK_T0_CUSTOM: u16 = 0b0_1000_1011_0110;

struct RefinementContextGatherer<'a> {
    at_pixels: &'a [AdaptiveTemplatePixel; 2],
    reference_dx: i32,
    reference_dy: i32,
    reg_y: u32,
    reg_cur_x: u32,
    reg_m1: Word,
    reg_cur: Word,
    ref_cur_x: i32,
    ref_m1: Word,
    ref_cur: Word,
    ref_p1: Word,
    ctx: u16,
}

impl<'a> RefinementContextGatherer<'a> {
    fn new(config: &'a RefinementConfig, reference_dx: i32, reference_dy: i32) -> Self {
        Self {
            at_pixels: &config.at_pixels,
            reference_dx,
            reference_dy,
            reg_y: 0,
            reg_cur_x: 0,
            reg_m1: 0,
            reg_cur: 0,
            ref_cur_x: 0,
            ref_m1: 0,
            ref_cur: 0,
            ref_p1: 0,
            ctx: 0,
        }
    }

    fn start_row(&mut self, region: &Bitmap, reference: &Bitmap, y: u32) {
        self.reg_y = y;

        self.reg_cur_x = 0;
        self.reg_m1 = if y >= 1 {
            ContextGatherer::load_word(region, y - 1, 0)
        } else {
            0
        };
        self.reg_cur = 0;

        self.load_reference_words(reference, -self.reference_dx - 1);
        let rbx = 1;

        let reg_m1_0 = ContextGatherer::get_buf_pixel(self.reg_m1, 0);
        let ref_m1_0 = ContextGatherer::get_buf_pixel(self.ref_m1, rbx);
        let ref_cur_m1 = ContextGatherer::get_buf_pixel(self.ref_cur, rbx - 1);
        let ref_cur_0 = ContextGatherer::get_buf_pixel(self.ref_cur, rbx);
        let ref_p1_m1 = ContextGatherer::get_buf_pixel(self.ref_p1, rbx - 1);
        let ref_p1_0 = ContextGatherer::get_buf_pixel(self.ref_p1, rbx);
        self.ctx = (reg_m1_0 << 10)
            | (ref_m1_0 << 6)
            | (ref_cur_m1 << 4)
            | (ref_cur_0 << 3)
            | (ref_p1_m1 << 1)
            | ref_p1_0;
    }

    #[inline(always)]
    fn maybe_reload_buffers(&mut self, region: &Bitmap, reference: &Bitmap, x: u32) {
        if x + 1 >= self.reg_cur_x + WORD_BITS {
            let new_start = x.saturating_sub(1);
            self.reg_cur_x = new_start;
            self.reg_m1 = if self.reg_y >= 1 {
                ContextGatherer::load_word(region, self.reg_y - 1, new_start)
            } else {
                0
            };
            self.reg_cur = ContextGatherer::load_word(region, self.reg_y, new_start);
        }

        let ref_x = x as i32 - self.reference_dx;
        if ref_x + 1 >= self.ref_cur_x + WORD_BITS as i32 {
            self.load_reference_words(reference, ref_x - 1);
        }
    }

    fn load_reference_words(&mut self, reference: &Bitmap, start: i32) {
        let ref_y = self.reg_y as i32 - self.reference_dy;
        let load = |row: i32| {
            // Negative rows wrap to large values, which lie outside the bitmap.
            let row = row as u32;
            if start >= 0 {
                ContextGatherer::load_word(reference, row, start as u32)
            } else if start > -(WORD_BITS as i32) {
                ContextGatherer::load_word(reference, row, 0) >> start.unsigned_abs()
            } else {
                0
            }
        };

        self.ref_cur_x = start;
        self.ref_m1 = load(ref_y - 1);
        self.ref_cur = load(ref_y);
        self.ref_p1 = load(ref_y + 1);
    }

    #[inline(always)]
    fn reference_buffer_x(&self, x: u32) -> u32 {
        (x as i32 - self.reference_dx - self.ref_cur_x) as u32
    }

    #[inline(always)]
    fn tpgr_all_same(&self, x: u32) -> bool {
        let rbx = self.reference_buffer_x(x);

        // The buffers are reloaded so that the pixels left and right of `rbx` always lie within them.
        #[inline(always)]
        fn extract_3bits(buf: Word, rbx: u32) -> u32 {
            #[allow(trivial_numeric_casts)]
            #[allow(clippy::unnecessary_cast)]
            {
                ((buf >> (WORD_SHIFT - rbx - 1)) & 0b111) as u32
            }
        }

        let m1 = extract_3bits(self.ref_m1, rbx);
        let cur = extract_3bits(self.ref_cur, rbx);
        let p1 = extract_3bits(self.ref_p1, rbx);

        m1 == cur && cur == p1 && (cur == 0 || cur == 0b111)
    }

    #[inline(always)]
    fn ref_center_pixel(&self, x: u32) -> u8 {
        let rbx = self.reference_buffer_x(x);

        ContextGatherer::get_buf_pixel(self.ref_cur, rbx) as u8
    }

    #[inline(always)]
    fn update_current_row(&mut self, x: u32, value: u8) {
        let bx = x - self.reg_cur_x;
        debug_assert!(bx < WORD_BITS);
        let bit_pos = WORD_SHIFT - bx;
        #[allow(trivial_numeric_casts)]
        let mask = (1 as Word) << bit_pos;
        self.reg_cur = (self.reg_cur & !mask) | ((value as Word) << bit_pos);
    }

    #[inline(always)]
    fn gather_template0_custom(&mut self, region: &Bitmap, reference: &Bitmap, x: u32) -> u16 {
        let bx = x - self.reg_cur_x;
        let ref_x_i = x as i32 - self.reference_dx;
        let rbx = self.reference_buffer_x(x);

        let xi = x as i32;
        let yi = self.reg_y as i32;
        let ref_y = yi - self.reference_dy;
        let at1 = self.at_pixels[0];
        let at2 = self.at_pixels[1];

        let new_pixels = ((region.get_pixel((xi + at1.x as i32) as u32, (yi + at1.y as i32) as u32)
            as u16)
            << 12)
            | (ContextGatherer::get_buf_pixel(self.reg_m1, bx + 1) << 10)
            | (ContextGatherer::get_buf_pixel(self.reg_cur, bx.wrapping_sub(1)) << 9)
            | ((reference.get_pixel(
                (ref_x_i + at2.x as i32) as u32,
                (ref_y + at2.y as i32) as u32,
            ) as u16)
                << 8)
            | (ContextGatherer::get_buf_pixel(self.ref_m1, rbx + 1) << 6)
            | (ContextGatherer::get_buf_pixel(self.ref_cur, rbx + 1) << 3)
            | ContextGatherer::get_buf_pixel(self.ref_p1, rbx + 1);

        self.ctx = ((self.ctx << 1) & SHIFT_MASK_T0_CUSTOM) | new_pixels;
        self.ctx
    }
}
