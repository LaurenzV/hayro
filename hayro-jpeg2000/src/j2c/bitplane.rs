use alloc::vec::Vec;

use super::arithmetic_decoder::{ArithmeticDecoder, ArithmeticDecoderContext};
use super::build::{CodeBlock, SubBandType};
use super::codestream::CodeBlockStyle;
use super::decode::{DecompositionStorage, TileDecodeContext};
use crate::error::{DecodingError, Result, bail};
use crate::math::{MAX_SIMD_WIDTH, Simd, reconstruct_coefficients};

// The spec allows more bitplanes (T.800 Equation E-2), but the sign needs one of the bits.
pub(crate) const BITPLANE_BIT_SIZE: u32 = Coefficient::BITS - 1;

pub(crate) fn decode(
    code_block: &CodeBlock,
    sub_band_type: SubBandType,
    total_bitplanes: u8,
    style: &CodeBlockStyle,
    tile_ctx: &mut TileDecodeContext,
    storage: &DecompositionStorage<'_>,
    strict: bool,
) -> Result<()> {
    tile_ctx
        .bit_plane_decode_buffers
        .collect(code_block, storage);

    tile_ctx.bit_plane_decode_context.decode(
        code_block,
        sub_band_type,
        total_bitplanes,
        style,
        &tile_ctx.bit_plane_decode_buffers,
        strict,
    )
}

#[derive(Default)]
pub(crate) struct BitPlaneDecodeContext {
    // One entry per column of a stripe, with a border of one entry around the code block.
    flags: Vec<u32>,
    coefficients: Vec<[Coefficient; STRIPE_HEIGHT]>,
    width: usize,
    height: usize,
    last_bit_position: u8,
    ends_with_significance_propagation: bool,
}

impl BitPlaneDecodeContext {
    fn decode(
        &mut self,
        code_block: &CodeBlock,
        sub_band_type: SubBandType,
        total_bitplanes: u8,
        style: &CodeBlockStyle,
        buffers: &BitPlaneDecodeBuffers,
        strict: bool,
    ) -> Result<()> {
        // Lenient on files whose missing bitplanes exceed the total (issue 399).
        let bitplanes = if strict {
            total_bitplanes
                .checked_sub(code_block.missing_bit_planes)
                .ok_or(DecodingError::InvalidBitplaneCount)?
        } else {
            total_bitplanes.saturating_sub(code_block.missing_bit_planes)
        };

        if u32::from(bitplanes) > BITPLANE_BIT_SIZE {
            bail!(DecodingError::TooManyBitplanes);
        }

        let max_coding_passes = (3 * bitplanes).saturating_sub(2);

        if max_coding_passes < code_block.number_of_coding_passes && strict {
            bail!(DecodingError::TooManyCodingPasses);
        }

        self.reset(code_block);

        let mut passes = CodingPasses {
            zero_contexts: &ZERO_CONTEXTS[sub_band_type as usize],
            contexts: initial_contexts(),
            style,
            bitplanes,
            strict,
        };

        for segment in 0..buffers.segment_coding_passes.len() - 1 {
            let start = buffers.segment_coding_passes[segment];
            let end = buffers.segment_coding_passes[segment + 1].min(max_coding_passes);
            let data = &buffers.combined_layers
                [buffers.segment_ranges[segment]..buffers.segment_ranges[segment + 1]];

            // T.800 Table D.9.
            let is_raw =
                style.selective_arithmetic_coding_bypass && start >= 10 && !start.is_multiple_of(3);

            if is_raw {
                let mut decoder = RawDecoder::new(data);
                passes.decode(self, &mut decoder, start..end)?;

                if decoder.is_exhausted && strict {
                    bail!(DecodingError::CodeBlockDecodeFailure);
                }
            } else {
                passes.decode(self, &mut ArithmeticDecoder::new(data), start..end)?;
            }
        }

        let last_coding_pass = code_block
            .number_of_coding_passes
            .min(max_coding_passes)
            .saturating_sub(1);

        self.last_bit_position = bit_position(bitplanes, last_coding_pass);
        self.ends_with_significance_propagation = last_coding_pass % 3 == 1;

        Ok(())
    }

    fn reset(&mut self, code_block: &CodeBlock) {
        self.width = code_block.rect.width() as usize;
        self.height = code_block.rect.height() as usize;

        let stripes = self.height.div_ceil(STRIPE_HEIGHT);
        let stride = self.width + 2;

        self.flags.clear();
        self.flags.resize((stripes + 2) * stride, 0);

        self.coefficients.clear();
        self.coefficients
            .resize(stripes * self.width, [0; STRIPE_HEIGHT]);

        self.flags[stripes * stride..][..stride].fill(missing_rows(self.height));
    }

    #[inline(always)]
    pub(crate) fn reconstruct<S: Simd>(
        &self,
        simd: S,
        output: &mut [f32],
        output_stride: usize,
        irreversible: bool,
        roi_shift: u8,
        step: f32,
    ) {
        for (y, row) in output
            .chunks_mut(output_stride)
            .take(self.height)
            .enumerate()
        {
            let columns = &self.coefficients[y / STRIPE_HEIGHT * self.width..][..self.width];

            for (columns, output) in columns
                .chunks(S::LANES)
                .zip(row[..self.width].chunks_mut(S::LANES))
            {
                let mut coefficients = [0_i32; MAX_SIMD_WIDTH];
                let mut bit_positions = [0_i32; MAX_SIMD_WIDTH];

                for ((column, coefficient), position) in columns
                    .iter()
                    .zip(&mut coefficients)
                    .zip(&mut bit_positions)
                {
                    (*coefficient, *position) =
                        self.undo_roi_shift(column[y % STRIPE_HEIGHT], roi_shift);
                }

                if output.len() == S::LANES {
                    reconstruct_coefficients(
                        simd,
                        &coefficients,
                        &bit_positions,
                        irreversible,
                        step,
                        output,
                    );
                } else {
                    let mut values = [0.0; MAX_SIMD_WIDTH];
                    reconstruct_coefficients(
                        simd,
                        &coefficients,
                        &bit_positions,
                        irreversible,
                        step,
                        &mut values,
                    );
                    output.copy_from_slice(&values[..output.len()]);
                }
            }
        }
    }

    #[inline(always)]
    fn undo_roi_shift(&self, coefficient: Coefficient, roi_shift: u8) -> (i32, i32) {
        let mut position = self.last_bit_position;

        // The other significant coefficients would only have been refined by the next pass.
        if self.ends_with_significance_propagation && (coefficient >> position) & 1 == 0 {
            position += 1;
        }

        let magnitude = coefficient & !SIGN_BIT;
        let shifted = magnitude >> roi_shift.min(31);

        if shifted != 0 {
            (
                (shifted | (coefficient & SIGN_BIT)) as i32,
                i32::from(position.saturating_sub(roi_shift)),
            )
        } else {
            (coefficient as i32, i32::from(position))
        }
    }
}

#[derive(Default)]
pub(crate) struct BitPlaneDecodeBuffers {
    combined_layers: Vec<u8>,
    // Fenceposts: segment `i` spans entries `i..i + 1`.
    segment_ranges: Vec<usize>,
    segment_coding_passes: Vec<u8>,
}

impl BitPlaneDecodeBuffers {
    fn collect(&mut self, code_block: &CodeBlock, storage: &DecompositionStorage<'_>) {
        self.combined_layers.clear();
        self.segment_ranges.clear();
        self.segment_coding_passes.clear();
        self.segment_ranges.push(0);
        self.segment_coding_passes.push(0);

        let mut last_segment_idx = 0;
        let mut coding_passes = 0;

        for layer in &storage.layers[code_block.layers.clone()] {
            let Some(range) = layer.segments.clone() else {
                continue;
            };

            for segment in &storage.segments[range] {
                if segment.idx != last_segment_idx {
                    assert_eq!(segment.idx, last_segment_idx + 1);

                    self.segment_ranges.push(self.combined_layers.len());
                    self.segment_coding_passes.push(coding_passes);
                    last_segment_idx += 1;
                }

                self.combined_layers.extend(segment.data);
                coding_passes += segment.coding_pases;
            }
        }

        assert_eq!(coding_passes, code_block.number_of_coding_passes);

        self.segment_ranges.push(self.combined_layers.len());
        self.segment_coding_passes.push(coding_passes);
    }
}

// The sign in the highest bit and the magnitude in the others.
type Coefficient = u32;

const SIGN_BIT: Coefficient = 1 << BITPLANE_BIT_SIZE;

const STRIPE_HEIGHT: usize = 4;

fn bit_position(bitplanes: u8, coding_pass: u8) -> u8 {
    bitplanes.saturating_sub(1 + coding_pass.div_ceil(3))
}

// The flags of four coefficients, an idea borrowed from OpenJPEG. The ones of row `n` are the ones below
// shifted by `3 * n`. The signs above and below the stripe are at bits 18 and 31.
const FLAG_BITS: usize = 3;
const SIGNIFICANT_TOP_LEFT: u32 = 1 << 0;
const SIGNIFICANT_TOP: u32 = 1 << 1;
const SIGNIFICANT_TOP_RIGHT: u32 = 1 << 2;
const SIGNIFICANT_LEFT: u32 = 1 << 3;
const SIGNIFICANT: u32 = 1 << 4;
const SIGNIFICANT_RIGHT: u32 = 1 << 5;
const SIGNIFICANT_BOTTOM: u32 = 1 << 7;
const SIGNIFICANT_NEIGHBORS: u32 = 0x1FF & !SIGNIFICANT;
const SIGNIFICANT_DIRECT_NEIGHBORS: u32 =
    SIGNIFICANT_TOP | SIGNIFICANT_LEFT | SIGNIFICANT_RIGHT | SIGNIFICANT_BOTTOM;

const SIGN_ABOVE_STRIPE_SHIFT: usize = 18;
const SIGN_SHIFT: usize = 19;
const SIGN_BELOW_STRIPE_SHIFT: usize = 31;
const REFINED: u32 = 1 << 20;
const CODED: u32 = 1 << 21;
const CODED_ALL: u32 = CODED | (CODED << 3) | (CODED << 6) | (CODED << 9);

// The rows that the last stripe lacks count as coded, so that all passes skip them.
fn missing_rows(height: usize) -> u32 {
    match height % STRIPE_HEIGHT {
        0 => 0,
        rows => CODED_ALL & (!0 << (CODED.trailing_zeros() as usize + rows * FLAG_BITS)),
    }
}

const NUM_CONTEXTS: usize = 19;
const RUN_LENGTH_CONTEXT: usize = 17;
const UNIFORM_CONTEXT: usize = 18;

type Contexts = [ArithmeticDecoderContext; NUM_CONTEXTS];

// T.800 Table D.7.
fn initial_contexts() -> Contexts {
    let mut contexts = [ArithmeticDecoderContext::new(0); NUM_CONTEXTS];
    contexts[0] = ArithmeticDecoderContext::new(4);
    contexts[RUN_LENGTH_CONTEXT] = ArithmeticDecoderContext::new(3);
    contexts[UNIFORM_CONTEXT] = ArithmeticDecoderContext::new(46);
    contexts
}

struct CodingPasses<'a> {
    zero_contexts: &'static [u8; 512],
    contexts: Contexts,
    style: &'a CodeBlockStyle,
    bitplanes: u8,
    strict: bool,
}

impl CodingPasses<'_> {
    fn decode(
        &mut self,
        ctx: &mut BitPlaneDecodeContext,
        decoder: &mut impl BitDecoder,
        coding_passes: core::ops::Range<u8>,
    ) -> Result<()> {
        for coding_pass in coding_passes {
            let bit = 1 << bit_position(self.bitplanes, coding_pass);

            match coding_pass % 3 {
                0 => {
                    self.cleanup(ctx, decoder, bit);

                    if self.style.segmentation_symbols {
                        let symbol = (0..4).fold(0, |symbol, _| {
                            (symbol << 1) | decoder.read_bit(&mut self.contexts[UNIFORM_CONTEXT])
                        });

                        if symbol != 0b1010 && self.strict {
                            bail!(DecodingError::CodeBlockDecodeFailure);
                        }
                    }
                }
                1 => self.propagate_significance(ctx, decoder, bit),
                _ => self.refine_magnitude(ctx, decoder, bit),
            }

            if self.style.reset_context_probabilities {
                self.contexts = initial_contexts();
            }
        }

        Ok(())
    }

    #[inline(never)]
    fn propagate_significance(
        &mut self,
        ctx: &mut BitPlaneDecodeContext,
        decoder: &mut impl BitDecoder,
        bit: Coefficient,
    ) {
        let mut local = decoder.clone();
        self.for_each_column(
            ctx,
            #[inline(always)]
            |passes, column| {
                if column.flags != 0 {
                    passes.propagate_row::<0, _>(column, &mut local, bit);
                    passes.propagate_row::<1, _>(column, &mut local, bit);
                    passes.propagate_row::<2, _>(column, &mut local, bit);
                    passes.propagate_row::<3, _>(column, &mut local, bit);
                }
            },
        );
        *decoder = local;
    }

    #[inline(always)]
    fn propagate_row<const ROW: usize, D: BitDecoder>(
        &mut self,
        column: &mut Column<'_>,
        decoder: &mut D,
        bit: Coefficient,
    ) {
        let flags = column.flags >> (ROW * FLAG_BITS);

        if flags & (SIGNIFICANT | CODED) == 0 && flags & SIGNIFICANT_NEIGHBORS != 0 {
            column.flags |= CODED << (ROW * FLAG_BITS);

            if self.read_zero_coding(decoder, flags) != 0 {
                self.read_sign::<ROW, _>(column, decoder, bit);
            }
        }
    }

    #[inline(never)]
    fn refine_magnitude(
        &mut self,
        ctx: &mut BitPlaneDecodeContext,
        decoder: &mut impl BitDecoder,
        bit: Coefficient,
    ) {
        let mut local = decoder.clone();
        self.for_each_column(
            ctx,
            #[inline(always)]
            |passes, column| {
                if column.flags != 0 {
                    passes.refine_row::<0, _>(column, &mut local, bit);
                    passes.refine_row::<1, _>(column, &mut local, bit);
                    passes.refine_row::<2, _>(column, &mut local, bit);
                    passes.refine_row::<3, _>(column, &mut local, bit);
                }
            },
        );
        *decoder = local;
    }

    #[inline(always)]
    fn refine_row<const ROW: usize, D: BitDecoder>(
        &mut self,
        column: &mut Column<'_>,
        decoder: &mut D,
        bit: Coefficient,
    ) {
        let flags = column.flags >> (ROW * FLAG_BITS);

        if flags & (SIGNIFICANT | CODED) == SIGNIFICANT {
            let context = if flags & REFINED != 0 {
                16
            } else {
                14 + usize::from(flags & SIGNIFICANT_NEIGHBORS != 0)
            };

            let is_set = decoder.read_bit(&mut self.contexts[context]);
            column.coefficients[ROW] |= bit * is_set;
            column.flags |= REFINED << (ROW * FLAG_BITS);
        }
    }

    #[inline(never)]
    fn cleanup(
        &mut self,
        ctx: &mut BitPlaneDecodeContext,
        decoder: &mut impl BitDecoder,
        bit: Coefficient,
    ) {
        let mut local = decoder.clone();
        self.for_each_column(
            ctx,
            #[inline(always)]
            |passes, column| {
                if column.flags != 0 {
                    passes.cleanup_row::<0, _>(column, &mut local, bit);
                    passes.cleanup_row::<1, _>(column, &mut local, bit);
                    passes.cleanup_row::<2, _>(column, &mut local, bit);
                    passes.cleanup_row::<3, _>(column, &mut local, bit);
                    column.flags = (column.flags & !CODED_ALL) | column.missing_rows;
                } else if local.read_bit(&mut passes.contexts[RUN_LENGTH_CONTEXT]) != 0 {
                    let uniform = &mut passes.contexts[UNIFORM_CONTEXT];
                    let first_row = (local.read_bit(uniform) << 1) | local.read_bit(uniform);

                    match first_row {
                        0 => {
                            passes.read_sign::<0, _>(column, &mut local, bit);
                            passes.cleanup_row::<1, _>(column, &mut local, bit);
                            passes.cleanup_row::<2, _>(column, &mut local, bit);
                            passes.cleanup_row::<3, _>(column, &mut local, bit);
                        }
                        1 => {
                            passes.read_sign::<1, _>(column, &mut local, bit);
                            passes.cleanup_row::<2, _>(column, &mut local, bit);
                            passes.cleanup_row::<3, _>(column, &mut local, bit);
                        }
                        2 => {
                            passes.read_sign::<2, _>(column, &mut local, bit);
                            passes.cleanup_row::<3, _>(column, &mut local, bit);
                        }
                        _ => passes.read_sign::<3, _>(column, &mut local, bit),
                    }
                }
            },
        );
        *decoder = local;
    }

    #[inline(always)]
    fn cleanup_row<const ROW: usize, D: BitDecoder>(
        &mut self,
        column: &mut Column<'_>,
        decoder: &mut D,
        bit: Coefficient,
    ) {
        let flags = column.flags >> (ROW * FLAG_BITS);

        if flags & (SIGNIFICANT | CODED) == 0 && self.read_zero_coding(decoder, flags) != 0 {
            self.read_sign::<ROW, _>(column, decoder, bit);
        }
    }

    #[inline(always)]
    fn read_zero_coding(&mut self, decoder: &mut impl BitDecoder, flags: u32) -> u32 {
        let context = self.zero_contexts[(flags & SIGNIFICANT_NEIGHBORS) as usize];
        decoder.read_bit(&mut self.contexts[context as usize])
    }

    #[inline(always)]
    fn read_sign<const ROW: usize, D: BitDecoder>(
        &mut self,
        column: &mut Column<'_>,
        decoder: &mut D,
        bit: Coefficient,
    ) {
        let (context, xor_bit) = column.sign_context::<ROW>();
        let mut sign = decoder.read_bit(&mut self.contexts[context as usize]);

        if !D::IS_RAW {
            sign ^= u32::from(xor_bit);
        }

        column.coefficients[ROW] = (sign << BITPLANE_BIT_SIZE) | bit;
        column.set_significant::<ROW>(sign, self.style.vertically_causal_context);
    }

    #[inline(always)]
    fn for_each_column(
        &mut self,
        ctx: &mut BitPlaneDecodeContext,
        mut action: impl FnMut(&mut Self, &mut Column<'_>),
    ) {
        let stride = ctx.width + 2;
        let stripes = ctx.height.div_ceil(STRIPE_HEIGHT);

        for (stripe, coefficients) in ctx.coefficients.chunks_exact_mut(ctx.width).enumerate() {
            let flags = &mut ctx.flags[stripe * stride..][..3 * stride];
            let (above, flags) = flags.split_at_mut(stride);
            let (current, below) = flags.split_at_mut(stride);

            let missing_rows = if stripe + 1 == stripes {
                missing_rows(ctx.height)
            } else {
                0
            };

            for (x, coefficients) in coefficients.iter_mut().enumerate() {
                let mut column = Column {
                    flags: current[x + 1],
                    above: above[x..].first_chunk_mut().unwrap(),
                    current: current[x..].first_chunk_mut().unwrap(),
                    below: below[x..].first_chunk_mut().unwrap(),
                    coefficients,
                    missing_rows,
                };

                action(self, &mut column);
                column.current[1] = column.flags;
            }
        }
    }
}

struct Column<'a> {
    flags: u32,
    above: &'a mut [u32; 3],
    // The flags in the middle are outdated.
    current: &'a mut [u32; 3],
    below: &'a mut [u32; 3],
    coefficients: &'a mut [Coefficient; STRIPE_HEIGHT],
    missing_rows: u32,
}

impl Column<'_> {
    #[inline(always)]
    fn sign_context<const ROW: usize>(&self) -> (u8, bool) {
        let sign = {
            #[inline(always)]
            |flags: u32, shift: usize| (flags >> shift) & 1
        };

        let shift = ROW * FLAG_BITS;
        let top_shift = if ROW == 0 {
            SIGN_ABOVE_STRIPE_SHIFT
        } else {
            SIGN_SHIFT + shift - FLAG_BITS
        };

        // The significances are at the odd bits, which leaves the even ones for the signs.
        let index = ((self.flags >> shift) & SIGNIFICANT_DIRECT_NEIGHBORS)
            | sign(self.flags, top_shift)
            | (sign(self.current[0], SIGN_SHIFT + shift) << 2)
            | (sign(self.current[2], SIGN_SHIFT + shift) << 4)
            | (sign(self.flags, SIGN_SHIFT + shift + FLAG_BITS) << 6);

        SIGN_CONTEXTS[index as usize]
    }

    #[inline(always)]
    fn set_significant<const ROW: usize>(&mut self, sign: u32, vertically_causal: bool) {
        let shift = ROW * FLAG_BITS;
        self.flags |= (SIGNIFICANT | (sign << SIGN_SHIFT)) << shift;
        self.current[0] |= SIGNIFICANT_RIGHT << shift;
        self.current[2] |= SIGNIFICANT_LEFT << shift;

        if ROW == 0 && !vertically_causal {
            let shift = STRIPE_HEIGHT * FLAG_BITS;
            self.above[0] |= SIGNIFICANT_RIGHT << shift;
            self.above[1] |= (SIGNIFICANT << shift) | (sign << SIGN_BELOW_STRIPE_SHIFT);
            self.above[2] |= SIGNIFICANT_LEFT << shift;
        }

        if ROW == STRIPE_HEIGHT - 1 {
            self.below[0] |= SIGNIFICANT_TOP_RIGHT;
            self.below[1] |= SIGNIFICANT_TOP | (sign << SIGN_ABOVE_STRIPE_SHIFT);
            self.below[2] |= SIGNIFICANT_TOP_LEFT;
        }
    }
}

trait BitDecoder: Clone {
    const IS_RAW: bool;

    fn read_bit(&mut self, context: &mut ArithmeticDecoderContext) -> u32;
}

impl BitDecoder for ArithmeticDecoder<'_> {
    const IS_RAW: bool = false;

    #[inline(always)]
    fn read_bit(&mut self, context: &mut ArithmeticDecoderContext) -> u32 {
        Self::read_bit(self, context)
    }
}

// T.800 D.6.
#[derive(Clone)]
struct RawDecoder<'a> {
    data: core::slice::Iter<'a, u8>,
    byte: u8,
    remaining_bits: u8,
    is_exhausted: bool,
}

impl<'a> RawDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data: data.iter(),
            byte: 0,
            remaining_bits: 0,
            is_exhausted: false,
        }
    }
}

impl BitDecoder for RawDecoder<'_> {
    const IS_RAW: bool = true;

    #[inline(always)]
    fn read_bit(&mut self, _: &mut ArithmeticDecoderContext) -> u32 {
        if self.remaining_bits == 0 {
            self.remaining_bits = if self.byte == 0xFF { 7 } else { 8 };
            self.byte = self.data.next().copied().unwrap_or_else(|| {
                self.is_exhausted = true;
                0xFF
            });
        }

        self.remaining_bits -= 1;
        u32::from(self.byte >> self.remaining_bits) & 1
    }
}

// T.800 Table D.1, indexed by the sub-band type and the significance of the neighbors.
static ZERO_CONTEXTS: [[u8; 512]; 4] = {
    let mut tables = [[0; 512]; 4];
    let mut flags = 0;

    while flags < 512 {
        let horizontal = count(flags, SIGNIFICANT_LEFT | SIGNIFICANT_RIGHT);
        let vertical = count(flags, SIGNIFICANT_TOP | SIGNIFICANT_BOTTOM);
        let diagonal = count(flags, SIGNIFICANT_NEIGHBORS & !SIGNIFICANT_DIRECT_NEIGHBORS);

        let low_pass = zero_context(horizontal, vertical, diagonal);
        tables[SubBandType::LowLow as usize][flags] = low_pass;
        tables[SubBandType::LowHigh as usize][flags] = low_pass;
        tables[SubBandType::HighLow as usize][flags] = zero_context(vertical, horizontal, diagonal);
        tables[SubBandType::HighHigh as usize][flags] =
            diagonal_zero_context(horizontal + vertical, diagonal);

        flags += 1;
    }

    tables
};

const fn count(flags: usize, mask: u32) -> u32 {
    (flags as u32 & mask).count_ones()
}

const fn zero_context(horizontal: u32, vertical: u32, diagonal: u32) -> u8 {
    match (horizontal, vertical, diagonal) {
        (2, _, _) => 8,
        (1, 1.., _) => 7,
        (1, 0, 1..) => 6,
        (1, 0, 0) => 5,
        (_, 2, _) => 4,
        (_, 1, _) => 3,
        (_, _, 2..) => 2,
        (_, _, diagonal) => diagonal as u8,
    }
}

const fn diagonal_zero_context(direct: u32, diagonal: u32) -> u8 {
    match (diagonal, direct) {
        (3.., _) => 8,
        (2, 1..) => 7,
        (2, 0) => 6,
        (1, 2..) => 5,
        (1, 1) => 4,
        (1, 0) => 3,
        (_, 2..) => 2,
        (_, direct) => direct as u8,
    }
}

// T.800 Table D.3, indexed as described in `Column::sign_context`.
static SIGN_CONTEXTS: [(u8, bool); 256] = {
    let mut contexts = [(0, false); 256];
    let mut index = 0;

    while index < 256 {
        let horizontal = contribution(index >> 2, index >> 4);
        let vertical = contribution(index, index >> 6);

        contexts[index] = match (horizontal, vertical) {
            (1, 1) => (13, false),
            (1, 0) => (12, false),
            (1, _) => (11, false),
            (0, 1) => (10, false),
            (0, 0) => (9, false),
            (0, _) => (10, true),
            (_, 1) => (11, true),
            (_, 0) => (12, true),
            (_, _) => (13, true),
        };

        index += 1;
    }

    contexts
};

// T.800 Table D.2. Bit 0 of each neighbor is its sign and bit 1 its significance.
const fn contribution(first: usize, second: usize) -> i32 {
    const VALUES: [i32; 4] = [0, 0, 1, -1];

    (VALUES[first & 3] + VALUES[second & 3]).signum()
}
