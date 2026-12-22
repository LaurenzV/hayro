use super::{AdaptiveTemplatePixel, RegionSegmentInfo, Template, parse_region_segment_info};
use crate::DecodeState;
use crate::arithmetic_decoder::{
    ArithmeticDecoder, ArithmeticDecoderContext, ArithmeticRegisters, ArithmeticStream,
};
use crate::bitmap::{Bitmap, WORD_BITS, WORD_SHIFT, Word};
use crate::cancel::{Cancel, row_mask};
use crate::error::{Cancelled, FormatError, ParseError, RegionError, Result, TemplateError, bail};
use crate::reader::Reader;

pub(crate) fn decode(
    header: &GenericRegionHeader<'_>,
    bitmap: &mut Bitmap,
    ctx: &mut DecodeState<'_>,
) -> Result<()> {
    let data = header.data;

    if header.mmr {
        let _ = decode_bitmap_mmr(bitmap, data, header.strict, ctx.cancel)?;
    } else {
        let mut decoder = ArithmeticDecoder::new(data);
        ctx.contexts.clear();
        ctx.contexts.resize(
            1 << header.template.context_bits(),
            ArithmeticDecoderContext::default(),
        );

        match &header.adaptive_template_pixels {
            GenericTemplatePixels::Regular(at_pixels) => decode_bitmap_arithmetic_coding(
                bitmap,
                &mut decoder,
                ctx.contexts,
                header.template,
                header.tpgdon,
                at_pixels,
                ctx.cancel,
            )?,
            GenericTemplatePixels::Extended(at_pixels) => decode_bitmap_extended_template(
                bitmap,
                &mut decoder,
                ctx.contexts,
                header.tpgdon,
                at_pixels,
                ctx.cancel,
            )?,
        }
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct GenericRegionHeader<'a> {
    pub(crate) region_info: RegionSegmentInfo,
    pub(crate) mmr: bool,
    pub(crate) template: Template,
    pub(crate) tpgdon: bool,
    pub(crate) adaptive_template_pixels: GenericTemplatePixels,
    pub(crate) data: &'a [u8],
    pub(crate) strict: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum GenericTemplatePixels {
    Regular([AdaptiveTemplatePixel; 4]),
    Extended([AdaptiveTemplatePixel; 12]),
}

const EXTENDED_TEMPLATE_NOMINAL: [(i16, i8); 12] = [
    (-2, 0),
    (0, -2),
    (-2, -1),
    (-1, -2),
    (1, -2),
    (2, -1),
    (-3, 0),
    (-4, 0),
    (2, -2),
    (3, -1),
    (-2, -2),
    (-3, -1),
];

// Template 0's context bits for the nominal A1-A12, so the SLTP context matches.
const EXTENDED_TEMPLATE_BITS: [u32; 12] = [1, 13, 9, 14, 12, 5, 2, 3, 11, 4, 15, 10];

pub(crate) fn parse<'a>(
    reader: &mut Reader<'a>,
    had_unknown_length: bool,
    strict: bool,
) -> Result<GenericRegionHeader<'a>> {
    let mut region_info = parse_region_segment_info(reader, strict)?;
    let flags = reader.read_byte().ok_or(ParseError::UnexpectedEof)?;

    if strict && flags & 0xE0 != 0 {
        bail!(FormatError::ReservedBits);
    }

    let mmr = flags & 0x01 != 0;

    let template = Template::from_byte(flags >> 1);
    let tpgdon = flags & 0x08 != 0;
    let ext_template = flags & 0x10 != 0 && !mmr && template == Template::Template0;
    let adaptive_template_pixels = if ext_template {
        let mut pixels = [AdaptiveTemplatePixel::default(); 12];
        for pixel in &mut pixels {
            *pixel = parse_adaptive_template_pixel(reader)?;
        }

        // At their nominal locations, A1-A12 form the same contexts as template 0 with default AT pixels.
        let nominal = pixels
            .iter()
            .zip(EXTENDED_TEMPLATE_NOMINAL)
            .all(|(pixel, (x, y))| pixel.x == x && pixel.y == y);

        if nominal {
            GenericTemplatePixels::Regular(Template::Template0.nominal_at_pixels())
        } else {
            GenericTemplatePixels::Extended(pixels)
        }
    } else if mmr {
        GenericTemplatePixels::Regular([AdaptiveTemplatePixel::default(); 4])
    } else {
        GenericTemplatePixels::Regular(parse_adaptive_template_pixels(reader, template)?)
    };
    let mut data = reader.tail().ok_or(ParseError::UnexpectedEof)?;

    if had_unknown_length {
        // Length has already been validated during segment parsing.
        let (head, tail) = data.split_at(data.len() - 4);
        let row_count = u32::from_be_bytes(tail.try_into().unwrap());

        if row_count > region_info.height {
            bail!(RegionError::InvalidDimension);
        }

        region_info.height = row_count;
        data = head;
    }

    Ok(GenericRegionHeader {
        region_info,
        mmr,
        template,
        tpgdon,
        adaptive_template_pixels,
        data,
        strict,
    })
}

pub(crate) fn parse_adaptive_template_pixels(
    reader: &mut Reader<'_>,
    template: Template,
) -> Result<[AdaptiveTemplatePixel; 4]> {
    let num_pixels = template.adaptive_template_pixels();

    let mut pixels = [AdaptiveTemplatePixel::default(); 4];

    for pixel in pixels.iter_mut().take(num_pixels) {
        *pixel = parse_adaptive_template_pixel(reader)?;
    }

    Ok(pixels)
}

pub(crate) fn decode_bitmap_mmr(
    bitmap: &mut Bitmap,
    data: &[u8],
    strict: bool,
    cancel: Cancel<'_>,
) -> Result<usize> {
    if bitmap.height == 0 {
        return Ok(0);
    }

    struct BitmapDecoder<'a> {
        bitmap: &'a mut Bitmap,
        y: u32,
    }

    impl hayro_ccitt::RowSink for BitmapDecoder<'_> {
        #[inline]
        fn push_row(&mut self, changes: &[u32]) {
            let stride = self.bitmap.stride as usize;
            let row_start = self.y as usize * stride;
            let row = &mut self.bitmap.data[row_start..row_start + stride];

            for span in changes.chunks(2) {
                let start = span[0];
                let end = span.get(1).copied().unwrap_or(self.bitmap.width);
                let first_word = (start / WORD_BITS) as usize;
                let last_word = ((end - 1) / WORD_BITS) as usize;
                let first_mask = Word::MAX >> (start % WORD_BITS);
                let end_bit = end % WORD_BITS;
                let last_mask = if end_bit == 0 {
                    Word::MAX
                } else {
                    Word::MAX << (WORD_BITS - end_bit)
                };

                if first_word == last_word {
                    row[first_word] |= first_mask & last_mask;
                } else {
                    row[first_word] |= first_mask;
                    fill_short(&mut row[first_word + 1..last_word], Word::MAX);
                    row[last_word] |= last_mask;
                }
            }

            self.y += 1;
        }
    }

    let width = bitmap.width;
    let height = bitmap.height;
    let mut decoder = BitmapDecoder { bitmap, y: 0 };

    let settings = hayro_ccitt::DecodeSettings {
        columns: width,
        rows: Some(height),
        // EOFB is optional when the data length is known.
        end_of_block: true,
        end_of_line: false,
        rows_are_byte_aligned: false,
        encoding: hayro_ccitt::EncodingMode::Group4,
        strict,
        cancel: cancel.ccitt(),
    };

    let result = hayro_ccitt::decode(data, &mut decoder, &settings);

    if result == Err(hayro_ccitt::DecodeError::Cancelled) {
        bail!(Cancelled);
    }

    if strict && (result.is_err() || decoder.y < height) {
        bail!(RegionError::InvalidMmrData);
    }

    Ok(result.unwrap_or(data.len()))
}

// Generics produced much slower code here than this macro.
macro_rules! decode_loop {
    ($bitmap:expr, $decoder:expr, $contexts:expr, $ctx_gatherer:expr,
     $tpgdon:expr, $sltp_context:expr, $gather:expr, $cancel:expr) => {{
        let bitmap: &mut Bitmap = $bitmap;
        let decoder: &mut ArithmeticDecoder<'_> = $decoder;
        let contexts: &mut [ArithmeticDecoderContext] = $contexts;
        let ctx_gatherer: &mut ContextGatherer<'_> = $ctx_gatherer;
        let width = bitmap.width;
        let height = bitmap.height;

        let mut ltp = false;
        let cancel: Cancel<'_> = $cancel;
        let check_mask = row_mask(width);

        for y in 0..height {
            if decoder.is_exhausted() {
                bail!(ParseError::UnexpectedEof);
            }

            if y & check_mask == check_mask {
                cancel.check()?;
            }

            if $tpgdon {
                let sltp = decoder.read_bit(&mut contexts[$sltp_context as usize]);
                ltp = ltp != (sltp != 0);
            }

            if ltp {
                if y > 0 {
                    let stride = bitmap.stride as usize;
                    let src = (y as usize - 1) * stride;
                    bitmap
                        .data
                        .copy_within(src..src + stride, y as usize * stride);
                }
            } else {
                ctx_gatherer.start_row(bitmap, y);

                for x in 0..width {
                    ctx_gatherer.maybe_reload_buffers(bitmap, x);
                    let context_bits = ($gather)(ctx_gatherer, bitmap, x) as usize;
                    let pixel = decoder.read_bit(&mut contexts[context_bits]);
                    let value = pixel as u8;

                    if value != 0 {
                        bitmap.set_pixel(x, y, value);
                        ctx_gatherer.update_current_row(x, value);
                    }
                }
            }
        }
    }};
}

pub(crate) fn decode_bitmap_arithmetic_coding(
    bitmap: &mut Bitmap,
    decoder: &mut ArithmeticDecoder<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    template: Template,
    tpgdon: bool,
    adaptive_template_pixels: &[AdaptiveTemplatePixel; 4],
    cancel: Cancel<'_>,
) -> Result<()> {
    if bitmap.width == 0 || bitmap.height == 0 {
        return Ok(());
    }

    let mut ctx_gatherer = ContextGatherer::new(template, adaptive_template_pixels);
    let sltp_context = sltp_context(template);

    if ctx_gatherer.use_default_at {
        let (mut regs, stream) = decoder.split();
        let result = match template {
            Template::Template0 => decode_default::<65536>(
                bitmap,
                &mut regs,
                stream,
                contexts,
                tpgdon,
                sltp_context,
                TEMPLATE0,
                cancel,
            ),
            Template::Template1 => decode_default::<8192>(
                bitmap,
                &mut regs,
                stream,
                contexts,
                tpgdon,
                sltp_context,
                TEMPLATE1,
                cancel,
            ),
            Template::Template2 => decode_default::<1024>(
                bitmap,
                &mut regs,
                stream,
                contexts,
                tpgdon,
                sltp_context,
                TEMPLATE2,
                cancel,
            ),
            Template::Template3 => decode_default::<1024>(
                bitmap,
                &mut regs,
                stream,
                contexts,
                tpgdon,
                sltp_context,
                TEMPLATE3,
                cancel,
            ),
        };
        decoder.merge(regs);
        result?;
    } else {
        match template {
            Template::Template0 => decode_loop!(
                bitmap,
                decoder,
                contexts,
                &mut ctx_gatherer,
                tpgdon,
                sltp_context,
                ContextGatherer::gather_template0_custom,
                cancel
            ),
            Template::Template1 => decode_loop!(
                bitmap,
                decoder,
                contexts,
                &mut ctx_gatherer,
                tpgdon,
                sltp_context,
                ContextGatherer::gather_template1_custom,
                cancel
            ),
            Template::Template2 => decode_loop!(
                bitmap,
                decoder,
                contexts,
                &mut ctx_gatherer,
                tpgdon,
                sltp_context,
                ContextGatherer::gather_template2_custom,
                cancel
            ),
            Template::Template3 => decode_loop!(
                bitmap,
                decoder,
                contexts,
                &mut ctx_gatherer,
                tpgdon,
                sltp_context,
                ContextGatherer::gather_template3_custom,
                cancel
            ),
        }
    }

    Ok(())
}

pub(crate) struct ContextGatherer<'a> {
    template: Template,
    at_pixels: &'a [AdaptiveTemplatePixel; 4],
    use_default_at: bool,
    max_right: u32,
    cur_y: u32,
    cur_x: u32,
    buf_m2: Word,
    buf_m1: Word,
    buf_cur: Word,
    ctx: u16,
}

impl<'a> ContextGatherer<'a> {
    pub(crate) fn new(template: Template, at_pixels: &'a [AdaptiveTemplatePixel; 4]) -> Self {
        let use_default_at = has_default_at_pixels(template, at_pixels);
        let max_right = match template {
            Template::Template0 | Template::Template1 => {
                if use_default_at {
                    3
                } else {
                    2
                }
            }
            Template::Template2 | Template::Template3 => {
                if use_default_at {
                    2
                } else {
                    1
                }
            }
        };
        Self {
            template,
            at_pixels,
            use_default_at,
            max_right,
            cur_y: 0,
            buf_m2: 0,
            buf_m1: 0,
            buf_cur: 0,
            cur_x: 0,
            ctx: 0,
        }
    }

    pub(crate) fn start_row(&mut self, bitmap: &Bitmap, y: u32) {
        self.cur_y = y;
        self.cur_x = 0;

        self.buf_m2 = if y >= 2 {
            Self::load_word(bitmap, y - 2, 0)
        } else {
            0
        };
        self.buf_m1 = if y >= 1 {
            Self::load_word(bitmap, y - 1, 0)
        } else {
            0
        };
        self.buf_cur = 0;

        self.ctx = if self.use_default_at {
            self.init_context_default()
        } else {
            self.init_context_custom()
        };
    }

    #[inline(always)]
    pub(crate) fn load_word(bitmap: &Bitmap, row_y: u32, start_x: u32) -> Word {
        let word_idx = start_x / WORD_BITS;

        if start_x.is_multiple_of(WORD_BITS) {
            bitmap.get_word(row_y, word_idx)
        } else {
            let bit_offset = start_x % WORD_BITS;
            let word1 = bitmap.get_word(row_y, word_idx);
            let word2 = bitmap.get_word(row_y, word_idx + 1);
            (word1 << bit_offset) | (word2 >> (WORD_BITS - bit_offset))
        }
    }

    #[inline]
    pub(crate) fn get_buf_pixel(buf: Word, pos: u32) -> u16 {
        if pos < WORD_BITS {
            ((buf >> (WORD_SHIFT - pos)) & 1) as u16
        } else {
            0
        }
    }

    #[inline(always)]
    pub(crate) fn maybe_reload_buffers(&mut self, bitmap: &Bitmap, x: u32) {
        if x + self.max_right >= self.cur_x + WORD_BITS {
            let new_start = x.saturating_sub(4);
            self.cur_x = new_start;
            self.buf_m2 = if self.cur_y >= 2 {
                Self::load_word(bitmap, self.cur_y - 2, new_start)
            } else {
                0
            };
            self.buf_m1 = if self.cur_y >= 1 {
                Self::load_word(bitmap, self.cur_y - 1, new_start)
            } else {
                0
            };
            self.buf_cur = Self::load_word(bitmap, self.cur_y, new_start);
        }
    }

    const SHIFT_MASK_T0: u16 = 0b0110_0011_1100_1110;
    const SHIFT_MASK_T1: u16 = 0b0001_1101_1110_0110;
    const SHIFT_MASK_T2: u16 = 0b0000_0011_0111_0010;
    const SHIFT_MASK_T3: u16 = 0b0000_0011_1100_1110;

    const SHIFT_MASK_T0_DEFAULT: u16 = 0b1111_0111_1110_1110;
    const SHIFT_MASK_T1_DEFAULT: u16 = 0b0001_1101_1111_0110;
    const SHIFT_MASK_T2_DEFAULT: u16 = 0b0000_0011_0111_1010;
    const SHIFT_MASK_T3_DEFAULT: u16 = 0b0000_0011_1110_1110;

    #[inline(always)]
    pub(crate) fn gather_template0_default(&mut self, _bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 2) << 11)
            | (Self::get_buf_pixel(self.buf_m1, bx + 3) << 4)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1));

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T0_DEFAULT) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    pub(crate) fn gather_template1_default(&mut self, _bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 2) << 9)
            | (Self::get_buf_pixel(self.buf_m1, bx + 3) << 3)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1));

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T1_DEFAULT) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    pub(crate) fn gather_template2_default(&mut self, _bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 1) << 7)
            | (Self::get_buf_pixel(self.buf_m1, bx + 2) << 2)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1));

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T2_DEFAULT) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    pub(crate) fn gather_template3_default(&mut self, _bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let new_pixels = (Self::get_buf_pixel(self.buf_m1, bx + 2) << 4)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1));

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T3_DEFAULT) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    pub(crate) fn update_current_row(&mut self, x: u32, value: u8) {
        debug_assert!(x >= self.cur_x && x < self.cur_x + WORD_BITS);

        let bit_pos = WORD_SHIFT - (x - self.cur_x);
        #[allow(trivial_numeric_casts)]
        let mask = (1 as Word) << bit_pos;
        self.buf_cur = (self.buf_cur & !mask) | ((value as Word) << bit_pos);
    }

    #[inline]
    fn init_context_custom(&self) -> u16 {
        match self.template {
            Template::Template0 => {
                let m2 = Self::get_buf_pixel(self.buf_m2, 0);
                let m1 = (Self::get_buf_pixel(self.buf_m1, 0) << 1)
                    | Self::get_buf_pixel(self.buf_m1, 1);
                (m2 << 12) | (m1 << 5)
            }
            Template::Template1 => {
                let m2 = (Self::get_buf_pixel(self.buf_m2, 0) << 1)
                    | Self::get_buf_pixel(self.buf_m2, 1);
                let m1 = (Self::get_buf_pixel(self.buf_m1, 0) << 1)
                    | Self::get_buf_pixel(self.buf_m1, 1);
                (m2 << 9) | (m1 << 4)
            }
            Template::Template2 => {
                let m2 = Self::get_buf_pixel(self.buf_m2, 0);
                let m1 = Self::get_buf_pixel(self.buf_m1, 0);
                (m2 << 7) | (m1 << 3)
            }
            Template::Template3 => {
                let m1 = Self::get_buf_pixel(self.buf_m1, 0);
                m1 << 5
            }
        }
    }

    #[inline]
    fn init_context_default(&self) -> u16 {
        match self.template {
            Template::Template0 => {
                (Self::get_buf_pixel(self.buf_m2, 0) << 12)
                    | (Self::get_buf_pixel(self.buf_m2, 1) << 11)
                    | (Self::get_buf_pixel(self.buf_m1, 0) << 6)
                    | (Self::get_buf_pixel(self.buf_m1, 1) << 5)
                    | (Self::get_buf_pixel(self.buf_m1, 2) << 4)
            }
            Template::Template1 => {
                (Self::get_buf_pixel(self.buf_m2, 0) << 10)
                    | (Self::get_buf_pixel(self.buf_m2, 1) << 9)
                    | (Self::get_buf_pixel(self.buf_m1, 0) << 5)
                    | (Self::get_buf_pixel(self.buf_m1, 1) << 4)
                    | (Self::get_buf_pixel(self.buf_m1, 2) << 3)
            }
            Template::Template2 => {
                (Self::get_buf_pixel(self.buf_m2, 0) << 7)
                    | (Self::get_buf_pixel(self.buf_m1, 0) << 3)
                    | (Self::get_buf_pixel(self.buf_m1, 1) << 2)
            }
            Template::Template3 => {
                (Self::get_buf_pixel(self.buf_m1, 0) << 5)
                    | (Self::get_buf_pixel(self.buf_m1, 1) << 4)
            }
        }
    }

    #[inline(always)]
    fn gather_template0_custom(&mut self, bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let xi = x as i32;
        let yi = self.cur_y as i32;

        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 1) << 12)
            | (Self::get_buf_pixel(self.buf_m1, bx + 2) << 5)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1))
            // Negative coordinates wrap to huge u32 values, which `get_pixel` treats as out of bounds.
            | ((bitmap.get_pixel((xi + self.at_pixels[3].x as i32) as u32, (yi + self.at_pixels[3].y as i32) as u32) as u16) << 15)
            | ((bitmap.get_pixel((xi + self.at_pixels[2].x as i32) as u32, (yi + self.at_pixels[2].y as i32) as u32) as u16) << 11)
            | ((bitmap.get_pixel((xi + self.at_pixels[1].x as i32) as u32, (yi + self.at_pixels[1].y as i32) as u32) as u16) << 10)
            | ((bitmap.get_pixel((xi + self.at_pixels[0].x as i32) as u32, (yi + self.at_pixels[0].y as i32) as u32) as u16) << 4);

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T0) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    fn gather_template1_custom(&mut self, bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let xi = x as i32;
        let yi = self.cur_y as i32;

        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 2) << 9)
            | (Self::get_buf_pixel(self.buf_m1, bx + 2) << 4)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1))
            | ((bitmap.get_pixel(
                (xi + self.at_pixels[0].x as i32) as u32,
                (yi + self.at_pixels[0].y as i32) as u32,
            ) as u16)
                << 3);

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T1) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    fn gather_template2_custom(&mut self, bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let xi = x as i32;
        let yi = self.cur_y as i32;

        let new_pixels = (Self::get_buf_pixel(self.buf_m2, bx + 1) << 7)
            | (Self::get_buf_pixel(self.buf_m1, bx + 1) << 3)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1))
            | ((bitmap.get_pixel(
                (xi + self.at_pixels[0].x as i32) as u32,
                (yi + self.at_pixels[0].y as i32) as u32,
            ) as u16)
                << 2);

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T2) | new_pixels;
        self.ctx
    }

    #[inline(always)]
    fn gather_template3_custom(&mut self, bitmap: &Bitmap, x: u32) -> u16 {
        let bx = x - self.cur_x;
        let xi = x as i32;
        let yi = self.cur_y as i32;

        let new_pixels = (Self::get_buf_pixel(self.buf_m1, bx + 1) << 5)
            | Self::get_buf_pixel(self.buf_cur, bx.wrapping_sub(1))
            | ((bitmap.get_pixel(
                (xi + self.at_pixels[0].x as i32) as u32,
                (yi + self.at_pixels[0].y as i32) as u32,
            ) as u16)
                << 4);

        self.ctx = ((self.ctx << 1) & Self::SHIFT_MASK_T3) | new_pixels;
        self.ctx
    }
}

fn decode_bitmap_extended_template(
    bitmap: &mut Bitmap,
    decoder: &mut ArithmeticDecoder<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    tpgdon: bool,
    at_pixels: &[AdaptiveTemplatePixel; 12],
    cancel: Cancel<'_>,
) -> Result<()> {
    let nominal_at_pixels = Template::Template0.nominal_at_pixels();
    let mut ctx_gatherer = ContextGatherer::new(Template::Template0, &nominal_at_pixels);

    let gather = |gatherer: &mut ContextGatherer<'_>, bitmap: &Bitmap, x: u32| {
        let y = gatherer.cur_y;
        let pixel = |dx: i32, dy: i32, bit: u32| {
            let value = bitmap.get_pixel((x as i32 + dx) as u32, (y as i32 + dy) as u32);
            (value as u16) << bit
        };

        let mut context = pixel(-1, 0, 0) | pixel(1, -1, 6) | pixel(0, -1, 7) | pixel(-1, -1, 8);
        for (at, bit) in at_pixels.iter().zip(EXTENDED_TEMPLATE_BITS) {
            context |= pixel(at.x as i32, at.y as i32, bit);
        }

        context
    };

    decode_loop!(
        bitmap,
        decoder,
        contexts,
        &mut ctx_gatherer,
        tpgdon,
        sltp_context(Template::Template0),
        gather,
        cancel
    );

    Ok(())
}

fn parse_adaptive_template_pixel(reader: &mut Reader<'_>) -> Result<AdaptiveTemplatePixel> {
    let x = reader.read_byte().ok_or(ParseError::UnexpectedEof)? as i8;
    let y = reader.read_byte().ok_or(ParseError::UnexpectedEof)? as i8;

    if y > 0 || (y == 0 && x >= 0) {
        bail!(TemplateError::InvalidAtPixel);
    }

    Ok(AdaptiveTemplatePixel { x: i16::from(x), y })
}

#[inline(always)]
fn fill_short<T: Copy>(slice: &mut [T], value: T) {
    let len = slice.len();

    // Overlapping fixed-size stores beat a `memset` call for the short spans that dominate.
    match len {
        0 => {}
        1..4 => {
            slice[0] = value;
            slice[len / 2] = value;
            slice[len - 1] = value;
        }
        4..8 => {
            slice[..4].copy_from_slice(&[value; 4]);
            slice[len - 4..].copy_from_slice(&[value; 4]);
        }
        8..16 => {
            slice[..8].copy_from_slice(&[value; 8]);
            slice[len - 8..].copy_from_slice(&[value; 8]);
        }
        16..=32 => {
            slice[..16].copy_from_slice(&[value; 16]);
            slice[len - 16..].copy_from_slice(&[value; 16]);
        }
        _ => slice.fill(value),
    }
}

fn sltp_context(template: Template) -> u16 {
    match template {
        Template::Template0 => 0b1001101100100101,
        Template::Template1 => 0b0011110010101,
        Template::Template2 => 0b0011100101,
        Template::Template3 => 0b0110010101,
    }
}

fn has_default_at_pixels(template: Template, at_pixels: &[AdaptiveTemplatePixel; 4]) -> bool {
    let count = template.adaptive_template_pixels();
    at_pixels[..count] == template.nominal_at_pixels()[..count]
}

#[derive(Clone, Copy)]
struct DefaultTemplate {
    m2: RowWindow,
    m1: RowWindow,
    cur_mask: u32,
}

impl DefaultTemplate {
    #[inline(always)]
    fn context(self, m2: u64, m1: u64, word: u32) -> usize {
        (self.m2.bits(m2) | self.m1.bits(m1) | (word & self.cur_mask)) as usize
    }
}

const TEMPLATE0: DefaultTemplate = DefaultTemplate {
    m2: RowWindow::new(0xF800, 13),
    m1: RowWindow::new(0x07F0, 7),
    cur_mask: 0x000F,
};

const TEMPLATE1: DefaultTemplate = DefaultTemplate {
    m2: RowWindow::new(0x1E00, 11),
    m1: RowWindow::new(0x01F8, 6),
    cur_mask: 0x0007,
};

const TEMPLATE2: DefaultTemplate = DefaultTemplate {
    m2: RowWindow::new(0x0380, 8),
    m1: RowWindow::new(0x007C, 4),
    cur_mask: 0x0003,
};

const TEMPLATE3: DefaultTemplate = DefaultTemplate {
    m2: RowWindow::new(0, 0),
    m1: RowWindow::new(0x03F0, 6),
    cur_mask: 0x000F,
};

// `center` is the context bit of the row's pixel in the current column.
#[derive(Clone, Copy)]
struct RowWindow {
    mask: u32,
    center: u32,
    byte_span: u64,
    word_span: u64,
}

impl RowWindow {
    const fn new(mask: u32, center: u32) -> Self {
        Self {
            mask,
            center,
            byte_span: Self::span(mask, 8),
            word_span: Self::span(mask, 32),
        }
    }

    const fn span(mask: u32, pixels: u32) -> u64 {
        let mut span = 0;
        let mut i = 0;

        while i < pixels {
            span |= ((mask as u64) << 32) >> i;
            i += 1;
        }

        span
    }

    #[inline(always)]
    fn load(self, row: &[Word], w: usize) -> u64 {
        if self.mask == 0 {
            return 0;
        }

        let word = |i: usize| u64::from(row.get(i).copied().unwrap_or(0));
        let prev = if w > 0 { word(w - 1) } else { 0 };
        let shift = self.center + 1;

        (prev << (shift + 32)) | (word(w) << shift) | (word(w + 1) >> (32 - shift))
    }

    #[inline(always)]
    fn bits(self, window: u64) -> u32 {
        ((window >> 32) as u32) & self.mask
    }
}

#[derive(Clone, Copy)]
struct Neighborhood {
    m2: u64,
    m1: u64,
    cur: Word,
}

#[inline(always)]
fn decode_default<const N: usize>(
    bitmap: &mut Bitmap,
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext],
    tpgdon: bool,
    sltp_context: u16,
    t: DefaultTemplate,
    cancel: Cancel<'_>,
) -> Result<()> {
    let contexts: &mut [ArithmeticDecoderContext; N] = (&mut contexts[..N]).try_into().unwrap();
    let width = bitmap.width;
    let stride = bitmap.stride as usize;
    let full_words = (width / WORD_BITS) as usize;
    let rem_bits = width % WORD_BITS;
    let check_mask = row_mask(width);
    let mut ltp = false;

    for y in 0..bitmap.height as usize {
        if stream.is_exhausted() {
            bail!(ParseError::UnexpectedEof);
        }

        if y as u32 & check_mask == check_mask {
            cancel.check()?;
        }

        if tpgdon {
            ltp ^= regs.read_bit(stream, &mut contexts[sltp_context as usize]) != 0;
        }

        if ltp {
            if y > 0 {
                bitmap
                    .data
                    .copy_within((y - 1) * stride..y * stride, y * stride);
            }

            continue;
        }

        let (above, rest) = bitmap.data.split_at_mut(y * stride);
        let row = &mut rest[..stride];
        let row_m1 = if y >= 1 {
            &above[(y - 1) * stride..]
        } else {
            &[]
        };
        let row_m2 = if y >= 2 {
            &above[(y - 2) * stride..][..stride]
        } else {
            &[]
        };
        let mut word = 0;

        for (w, out) in row.iter_mut().enumerate() {
            let mut n = Neighborhood {
                m2: t.m2.load(row_m2, w),
                m1: t.m1.load(row_m1, w),
                cur: word,
            };
            let pixels = if w < full_words { WORD_BITS } else { rem_bits };

            decode_word(regs, stream, contexts, t, &mut n, pixels);
            word = n.cur;
            *out = word << (WORD_BITS - pixels);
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
    if let Some(fill) = skip_uniform(
        regs,
        contexts,
        t,
        *n,
        t.m2.word_span,
        t.m1.word_span,
        pixels,
    ) {
        n.cur = fill;
        return;
    }

    let mut left = pixels;

    while left >= 8 {
        if let Some(fill) = skip_uniform(regs, contexts, t, *n, t.m2.byte_span, t.m1.byte_span, 8) {
            n.cur = (n.cur << 8) | (fill & 0xFF);
            n.m2 <<= 8;
            n.m1 <<= 8;
        } else {
            for _ in 0..4 {
                decode_pair(regs, stream, contexts, t, n);
            }
        }

        left -= 8;
    }

    for _ in 0..left / 2 {
        decode_pair(regs, stream, contexts, t, n);
    }

    if left & 1 != 0 {
        let ctx = t.context(n.m2, n.m1, n.cur);
        n.m2 <<= 1;
        n.m1 <<= 1;
        n.cur = (n.cur << 1) | regs.read_bit(stream, &mut contexts[ctx]);
    }
}

// If all template pixels equal the MPS, decoding it keeps them so, which allows skipping a run.
#[inline(always)]
fn skip_uniform<const N: usize>(
    regs: &mut ArithmeticRegisters,
    contexts: &[ArithmeticDecoderContext; N],
    t: DefaultTemplate,
    n: Neighborhood,
    m2_span: u64,
    m1_span: u64,
    pixels: u32,
) -> Option<u32> {
    let cur = n.cur & t.cur_mask;

    let (ctx, fill) = if cur == 0 && n.m2 & m2_span == 0 && n.m1 & m1_span == 0 {
        (0, 0)
    } else if cur == t.cur_mask && n.m2 & m2_span == m2_span && n.m1 & m1_span == m1_span {
        ((t.m2.mask | t.m1.mask | t.cur_mask) as usize, Word::MAX)
    } else {
        return None;
    };

    let context = contexts[ctx];
    (context.mps() == fill & 1 && regs.decode_mps_run(context, pixels)).then_some(fill)
}

#[inline(always)]
fn decode_pair<const N: usize>(
    regs: &mut ArithmeticRegisters,
    stream: &mut ArithmeticStream<'_>,
    contexts: &mut [ArithmeticDecoderContext; N],
    t: DefaultTemplate,
    n: &mut Neighborhood,
) {
    let ctx0 = t.context(n.m2, n.m1, n.cur);
    let base1 = t.context(n.m2 << 1, n.m1 << 1, n.cur << 1);
    n.m2 <<= 2;
    n.m1 <<= 2;
    n.cur = (n.cur << 2) | regs.read_bit_pair(stream, contexts, ctx0, [base1, base1 | 1]);
}
