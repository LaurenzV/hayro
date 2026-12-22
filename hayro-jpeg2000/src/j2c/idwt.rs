use alloc::vec;
use alloc::vec::Vec;

use super::build::{Decomposition, SubBand};
use super::codestream::WaveletTransform;
use super::decode::{DecompositionStorage, TileDecodeContext};
use super::rect::IntRect;
use crate::cancel::Cancel;
use crate::error::Result;
use crate::j2c::Header;
use crate::math::{self, F32Vec, Level, Simd, dispatch};

pub(crate) fn apply(
    storage: &DecompositionStorage<'_>,
    tile_ctx: &mut TileDecodeContext,
    component_idx: usize,
    header: &Header,
    transform: WaveletTransform,
    cancel: Cancel<'_>,
) -> Result<()> {
    let tile_decompositions = &storage.tile_decompositions[component_idx];

    let mut decompositions = &storage.decompositions[tile_decompositions.decompositions.clone()];
    decompositions = &decompositions[..decompositions
        .len()
        .saturating_sub(header.skipped_resolution_levels as usize)];
    let ll_sub_band = &storage.sub_bands[tile_decompositions.first_ll_sub_band];

    let (scratch_buf, output) = (&mut tile_ctx.idwt_scratch_buffer, &mut tile_ctx.idwt_output);

    let estimate_buffer_size = |decomposition: &Decomposition| {
        let total_width = decomposition.rect.width() as usize;
        let total_height = decomposition.rect.height() as usize;

        let min = total_width * total_height;
        // Sub-bands can be offset by one sample.
        let max = (total_width + 1) * (total_height + 1);

        (min, max)
    };

    if decompositions.is_empty() {
        output.coefficients.clear();
        output
            .coefficients
            .extend_from_slice(&storage.coefficients[ll_sub_band.coefficients.clone()]);

        output.rect = ll_sub_band.rect;

        return Ok(());
    }

    let last = decompositions.last().unwrap();
    let (s_min, s_max) = estimate_buffer_size(last);
    let row_buffer = &mut tile_ctx.idwt_row_buffer;
    let row_len = last.rect.width() as usize + 4;
    if row_buffer.len() < row_len {
        cancel.resize(row_buffer, row_len)?;
    }

    if output.coefficients.len() < s_min {
        output
            .coefficients
            .reserve_exact(s_max - output.coefficients.len());
    }

    if decompositions.len() > 1 {
        // The scratch buffer never holds more than the second-to-last decomposition.
        let (s_min, s_max) = estimate_buffer_size(&decompositions[decompositions.len() - 2]);

        if scratch_buf.len() < s_min {
            scratch_buf.reserve_exact(s_max - scratch_buf.len());
        }
    }

    // Start with the buffer that makes the last decomposition land in `coefficients`.
    let mut use_scratch = decompositions.len().is_multiple_of(2);

    let mut temp_output = filter_2d(
        IDWTInput::from_sub_band(ll_sub_band, storage),
        if use_scratch {
            scratch_buf
        } else {
            &mut output.coefficients
        },
        &decompositions[0],
        transform,
        storage,
        row_buffer,
        cancel,
    )?;

    for decomposition in decompositions.iter().skip(1) {
        use_scratch = !use_scratch;

        temp_output = if use_scratch {
            filter_2d(
                IDWTInput::from_output(&output.coefficients),
                scratch_buf,
                decomposition,
                transform,
                storage,
                row_buffer,
                cancel,
            )?
        } else {
            filter_2d(
                IDWTInput::from_output(scratch_buf),
                &mut output.coefficients,
                decomposition,
                transform,
                storage,
                row_buffer,
                cancel,
            )?
        };
    }

    output.rect = temp_output.rect;

    Ok(())
}

pub(crate) struct IDWTOutput {
    pub(crate) coefficients: Vec<f32>,
    pub(crate) rect: IntRect,
}

impl Default for IDWTOutput {
    fn default() -> Self {
        Self {
            coefficients: vec![],
            rect: IntRect::from_ltrb(0, 0, u32::MAX, u32::MAX),
        }
    }
}

struct IDWTTempOutput {
    rect: IntRect,
}

struct IDWTInput<'a> {
    coefficients: &'a [f32],
}

impl<'a> IDWTInput<'a> {
    fn from_sub_band(sub_band: &'a SubBand, storage: &'a DecompositionStorage<'_>) -> Self {
        IDWTInput {
            coefficients: &storage.coefficients[sub_band.coefficients.clone()],
        }
    }

    fn from_output(coefficients: &'a [f32]) -> Self {
        IDWTInput { coefficients }
    }
}

fn filter_2d(
    input: IDWTInput<'_>,
    coefficients: &mut Vec<f32>,
    decomposition: &Decomposition,
    transform: WaveletTransform,
    storage: &DecompositionStorage<'_>,
    row_buffer: &mut [f32],
    cancel: Cancel<'_>,
) -> Result<IDWTTempOutput> {
    dispatch!(Level::new(), simd => {
        filter_2d_inner(simd, input, coefficients, decomposition, transform, storage, row_buffer, cancel)
    })?;

    Ok(IDWTTempOutput {
        rect: decomposition.rect,
    })
}

#[inline(always)]
fn filter_2d_inner<S: Simd>(
    simd: S,
    input: IDWTInput<'_>,
    coefficients: &mut Vec<f32>,
    decomposition: &Decomposition,
    transform: WaveletTransform,
    storage: &DecompositionStorage<'_>,
    row_buffer: &mut [f32],
    cancel: Cancel<'_>,
) -> Result<()> {
    let width = decomposition.rect.width() as usize;
    let height = decomposition.rect.height() as usize;

    assert!(coefficients.capacity() >= width * height);

    // No clearing needed: interleaving overwrites every sample.
    cancel.resize(coefficients, width * height)?;

    if width == 0 || height == 0 {
        return Ok(());
    }

    interleave_and_filter_horizontal(
        simd,
        input,
        coefficients,
        decomposition,
        transform,
        storage,
        row_buffer,
        cancel,
    )?;
    filter_vertical(simd, coefficients, decomposition.rect, transform, cancel)
}

#[inline(always)]
fn interleave_and_filter_horizontal<S: Simd>(
    simd: S,
    input: IDWTInput<'_>,
    coefficients: &mut [f32],
    decomposition: &Decomposition,
    transform: WaveletTransform,
    storage: &DecompositionStorage<'_>,
    row_buffer: &mut [f32],
    cancel: Cancel<'_>,
) -> Result<()> {
    let IntRect {
        x0: u0,
        x1: u1,
        y0: v0,
        ..
    } = decomposition.rect;
    let width = decomposition.rect.width() as usize;

    let ll = input.coefficients;
    let sub_band = {
        #[inline(always)]
        |idx: usize| &storage.coefficients[storage.sub_bands[idx].coefficients.clone()]
    };
    let [hl, lh, hh] = decomposition.sub_bands;
    let (hl, lh, hh) = (sub_band(hl), sub_band(lh), sub_band(hh));

    let num_low = (u1.div_ceil(2) - u0.div_ceil(2)) as usize;
    let num_high = (u1 / 2 - u0 / 2) as usize;
    let (low, rest) = row_buffer.split_at_mut(num_low + 2);
    let high = &mut rest[..num_high + 2];
    let mut filter = HorizontalFilter {
        transform,
        low_first: u0.is_multiple_of(2),
        num_low,
        num_high,
        low,
        high,
    };

    let (first_low_row, first_high_row) = if v0.is_multiple_of(2) { (0, 1) } else { (1, 0) };
    filter.filter_rows(
        simd,
        ll,
        hl,
        coefficients
            .chunks_exact_mut(width)
            .skip(first_low_row)
            .step_by(2),
        cancel,
    )?;
    filter.filter_rows(
        simd,
        lh,
        hh,
        coefficients
            .chunks_exact_mut(width)
            .skip(first_high_row)
            .step_by(2),
        cancel,
    )
}

struct HorizontalFilter<'a> {
    transform: WaveletTransform,
    low_first: bool,
    num_low: usize,
    num_high: usize,
    low: &'a mut [f32],
    high: &'a mut [f32],
}

impl HorizontalFilter<'_> {
    #[inline(always)]
    fn filter_rows<'a, S: Simd>(
        &mut self,
        simd: S,
        low_band: &[f32],
        high_band: &[f32],
        rows: impl Iterator<Item = &'a mut [f32]>,
        cancel: Cancel<'_>,
    ) -> Result<()> {
        for (v, row) in rows.enumerate() {
            cancel.check()?;

            self.low[1..=self.num_low]
                .copy_from_slice(&low_band[v * self.num_low..][..self.num_low]);
            self.high[1..=self.num_high]
                .copy_from_slice(&high_band[v * self.num_high..][..self.num_high]);

            filter_1d(simd, self.transform, self)?;

            let low = &self.low[1..=self.num_low];
            let high = &self.high[1..=self.num_high];

            if self.low_first {
                interleave_row(simd, low, high, row);
            } else {
                interleave_row(simd, high, low, row);
            }
        }

        Ok(())
    }
}

impl<S: Simd> Lifting<S> for HorizontalFilter<'_> {
    #[inline(always)]
    fn num_samples(&self) -> usize {
        self.num_low + self.num_high
    }

    #[inline(always)]
    fn scale_low(&mut self, simd: S, factor: f32) -> Result<()> {
        scale(simd, &mut self.low[1..=self.num_low], factor);

        Ok(())
    }

    #[inline(always)]
    fn scale_high(&mut self, simd: S, factor: f32) -> Result<()> {
        scale(simd, &mut self.high[1..=self.num_high], factor);

        Ok(())
    }

    #[inline(always)]
    fn lift_low(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()> {
        let offset = usize::from(self.low_first);
        lift_band(simd, self.low, self.high, offset, f_simd, f_scalar);

        Ok(())
    }

    #[inline(always)]
    fn lift_high(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()> {
        let offset = usize::from(!self.low_first);
        lift_band(simd, self.high, self.low, offset, f_simd, f_scalar);

        Ok(())
    }
}

// Both bands have one sample of padding on each side.
#[inline(always)]
fn lift_band<S: Simd>(
    simd: S,
    target: &mut [f32],
    source: &mut [f32],
    offset: usize,
    f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S>,
    f_scalar: impl Fn(f32, f32, f32) -> f32,
) {
    let last = source.len() - 1;
    source[0] = source[1];
    source[last] = source[last - 1];

    let len = target.len() - 2;
    let target = &mut target[1..][..len];
    let left = &source[1 - offset..][..len];
    let right = &source[2 - offset..][..len];

    lift_samples(simd, target, left, right, f_simd, f_scalar);
}

#[inline(always)]
fn interleave_row<S: Simd>(simd: S, first: &[f32], second: &[f32], output: &mut [f32]) {
    let lanes = S::LANES;
    let num_pairs = first.len().min(second.len());
    let simd_pairs = num_pairs - num_pairs % lanes;

    for ((f, s), out) in first[..simd_pairs]
        .chunks_exact(lanes)
        .zip(second[..simd_pairs].chunks_exact(lanes))
        .zip(output[..simd_pairs * 2].chunks_exact_mut(2 * lanes))
    {
        let f = F32Vec::from_slice(simd, f);
        let s = F32Vec::from_slice(simd, s);
        f.store_interleaved_2(s, out);
    }

    let (output_pairs, _) = output[simd_pairs * 2..num_pairs * 2].as_chunks_mut::<2>();
    for ((f, s), out) in first[simd_pairs..num_pairs]
        .iter()
        .zip(&second[simd_pairs..num_pairs])
        .zip(output_pairs)
    {
        *out = [*f, *s];
    }

    if first.len() > num_pairs {
        output[num_pairs * 2] = first[num_pairs];
    }
}

#[inline(always)]
fn filter_vertical<S: Simd>(
    simd: S,
    coefficients: &mut [f32],
    rect: IntRect,
    transform: WaveletTransform,
    cancel: Cancel<'_>,
) -> Result<()> {
    let mut filter = VerticalFilter {
        cancel,
        coefficients,
        width: rect.width() as usize,
        height: rect.height() as usize,
        low_first: rect.y0.is_multiple_of(2),
    };

    filter_1d(simd, transform, &mut filter)
}

struct VerticalFilter<'a> {
    cancel: Cancel<'a>,
    coefficients: &'a mut [f32],
    width: usize,
    height: usize,
    low_first: bool,
}

impl VerticalFilter<'_> {
    #[inline(always)]
    fn scale_rows<S: Simd>(&mut self, simd: S, first_row: usize, factor: f32) -> Result<()> {
        for row in self
            .coefficients
            .chunks_exact_mut(self.width)
            .skip(first_row)
            .step_by(2)
        {
            self.cancel.check()?;

            scale(simd, row, factor);
        }

        Ok(())
    }

    #[inline(always)]
    fn lift_rows<S: Simd>(
        &mut self,
        simd: S,
        first_row: usize,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()> {
        let width = self.width;
        let height = self.height;

        for row in (first_row..height).step_by(2) {
            self.cancel.check()?;

            let above = if row == 0 { 1 } else { row - 1 };
            let below = if row == height - 1 {
                height - 2
            } else {
                row + 1
            };

            let (rows_before, rest) = self.coefficients.split_at_mut(row * width);
            let (current, rows_after) = rest.split_at_mut(width);
            let neighbor = {
                #[inline(always)]
                |r: usize| {
                    if r < row {
                        &rows_before[r * width..][..width]
                    } else {
                        &rows_after[(r - row - 1) * width..][..width]
                    }
                }
            };

            lift_samples(
                simd,
                current,
                neighbor(above),
                neighbor(below),
                f_simd,
                f_scalar,
            );
        }

        Ok(())
    }
}

impl<S: Simd> Lifting<S> for VerticalFilter<'_> {
    #[inline(always)]
    fn num_samples(&self) -> usize {
        self.height
    }

    #[inline(always)]
    fn scale_low(&mut self, simd: S, factor: f32) -> Result<()> {
        self.scale_rows(simd, usize::from(!self.low_first), factor)
    }

    #[inline(always)]
    fn scale_high(&mut self, simd: S, factor: f32) -> Result<()> {
        self.scale_rows(simd, usize::from(self.low_first), factor)
    }

    #[inline(always)]
    fn lift_low(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()> {
        self.lift_rows(simd, usize::from(!self.low_first), f_simd, f_scalar)
    }

    #[inline(always)]
    fn lift_high(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()> {
        self.lift_rows(simd, usize::from(self.low_first), f_simd, f_scalar)
    }
}

trait Lifting<S: Simd> {
    fn num_samples(&self) -> usize;

    fn scale_low(&mut self, simd: S, factor: f32) -> Result<()>;

    fn scale_high(&mut self, simd: S, factor: f32) -> Result<()>;

    fn lift_low(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()>;

    fn lift_high(
        &mut self,
        simd: S,
        f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S> + Copy,
        f_scalar: impl Fn(f32, f32, f32) -> f32 + Copy,
    ) -> Result<()>;
}

#[inline(always)]
fn filter_1d<S: Simd>(
    simd: S,
    transform: WaveletTransform,
    signal: &mut impl Lifting<S>,
) -> Result<()> {
    if signal.num_samples() == 1 {
        return signal.scale_high(simd, 0.5);
    }

    match transform {
        WaveletTransform::Reversible53 => filter_53r(simd, signal),
        WaveletTransform::Irreversible97 => filter_97i(simd, signal),
    }
}

#[inline(always)]
fn filter_53r<S: Simd>(simd: S, signal: &mut impl Lifting<S>) -> Result<()> {
    signal.lift_low(
        simd,
        #[inline(always)]
        |s, left, right| s - ((left + right + 2.0) * 0.25).floor(),
        #[inline(always)]
        |s, left, right| s - math::floor_f32(math::mul_add(left + right, 0.25, 0.5)),
    )?;

    signal.lift_high(
        simd,
        #[inline(always)]
        |s, left, right| s + ((left + right) * 0.5).floor(),
        #[inline(always)]
        |s, left, right| s + math::floor_f32((left + right) * 0.5),
    )?;

    Ok(())
}

#[inline(always)]
fn filter_97i<S: Simd>(simd: S, signal: &mut impl Lifting<S>) -> Result<()> {
    const NEG_ALPHA: f32 = 1.586_134_3;
    const NEG_BETA: f32 = 0.052_980_117;
    const NEG_GAMMA: f32 = -0.882_911_1;
    const NEG_DELTA: f32 = -0.443_506_87;
    const KAPPA: f32 = 1.230_174_1;
    const INV_KAPPA: f32 = 1.0 / KAPPA;

    let neg_alpha = F32Vec::splat(simd, NEG_ALPHA);
    let neg_beta = F32Vec::splat(simd, NEG_BETA);
    let neg_gamma = F32Vec::splat(simd, NEG_GAMMA);
    let neg_delta = F32Vec::splat(simd, NEG_DELTA);

    signal.scale_low(simd, KAPPA)?;
    signal.scale_high(simd, INV_KAPPA)?;

    signal.lift_low(
        simd,
        #[inline(always)]
        |s, left, right| (left + right).mul_add(neg_delta, s),
        #[inline(always)]
        |s, left, right| math::mul_add(left + right, NEG_DELTA, s),
    )?;

    signal.lift_high(
        simd,
        #[inline(always)]
        |s, left, right| (left + right).mul_add(neg_gamma, s),
        #[inline(always)]
        |s, left, right| math::mul_add(left + right, NEG_GAMMA, s),
    )?;

    signal.lift_low(
        simd,
        #[inline(always)]
        |s, left, right| (left + right).mul_add(neg_beta, s),
        #[inline(always)]
        |s, left, right| math::mul_add(left + right, NEG_BETA, s),
    )?;

    signal.lift_high(
        simd,
        #[inline(always)]
        |s, left, right| (left + right).mul_add(neg_alpha, s),
        #[inline(always)]
        |s, left, right| math::mul_add(left + right, NEG_ALPHA, s),
    )?;

    Ok(())
}

#[inline(always)]
fn lift_samples<S: Simd>(
    simd: S,
    target: &mut [f32],
    left: &[f32],
    right: &[f32],
    f_simd: impl Fn(F32Vec<S>, F32Vec<S>, F32Vec<S>) -> F32Vec<S>,
    f_scalar: impl Fn(f32, f32, f32) -> f32,
) {
    let lanes = S::LANES;
    let mut target_chunks = target.chunks_exact_mut(lanes);
    let left_chunks = left.chunks_exact(lanes);
    let right_chunks = right.chunks_exact(lanes);
    let left_rest = left_chunks.remainder();
    let right_rest = right_chunks.remainder();

    for ((t, l), r) in (&mut target_chunks).zip(left_chunks).zip(right_chunks) {
        let s = F32Vec::from_slice(simd, t);
        let l = F32Vec::from_slice(simd, l);
        let r = F32Vec::from_slice(simd, r);
        f_simd(s, l, r).store(t);
    }

    for ((t, l), r) in target_chunks
        .into_remainder()
        .iter_mut()
        .zip(left_rest)
        .zip(right_rest)
    {
        *t = f_scalar(*t, *l, *r);
    }
}

#[inline(always)]
fn scale<S: Simd>(simd: S, samples: &mut [f32], factor: f32) {
    let lanes = S::LANES;
    let factor_simd = F32Vec::splat(simd, factor);
    let mut chunks = samples.chunks_exact_mut(lanes);

    for chunk in &mut chunks {
        (F32Vec::from_slice(simd, chunk) * factor_simd).store(chunk);
    }

    for sample in chunks.into_remainder() {
        *sample *= factor;
    }
}
