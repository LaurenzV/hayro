use alloc::vec;
use alloc::vec::Vec;

use super::build::{Decomposition, SubBand};
use super::codestream::WaveletTransform;
use super::decode::{DecompositionStorage, TileDecodeContext};
use super::rect::IntRect;
use crate::cancel::Cancel;
use crate::error::Result;
use crate::j2c::Header;
use crate::math::{F32Vec, Level, MAX_SIMD_WIDTH, Simd, dispatch};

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
    let row_len = 4 * padded_band_len(last.rect.width() as usize);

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

    let sub_band = {
        #[inline(always)]
        |idx: usize| &storage.coefficients[storage.sub_bands[idx].coefficients.clone()]
    };
    let [hl, lh, hh] = decomposition.sub_bands;
    let bands = [input.coefficients, sub_band(hl), sub_band(lh), sub_band(hh)];

    match transform {
        WaveletTransform::Reversible53 => synthesize::<S, Reversible53>(
            simd,
            bands,
            coefficients,
            decomposition.rect,
            row_buffer,
            cancel,
        ),
        WaveletTransform::Irreversible97 => synthesize::<S, Irreversible97>(
            simd,
            bands,
            coefficients,
            decomposition.rect,
            row_buffer,
            cancel,
        ),
    }
}

// The steps of T.800 F.3.8, as pairs of one on the low-pass and one on the high-pass samples.
trait Wavelet {
    const NUM_PAIRS: usize;
    const LOW_GAIN: f32;
    const HIGH_GAIN: f32;

    fn lift_low<S: Simd>(simd: S, pair: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S>;

    fn lift_high<S: Simd>(simd: S, pair: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S>;

    // Returns the results `NUM_PAIRS` samples per band late.
    #[inline(always)]
    fn filter<S: Simd>(
        simd: S,
        state: &mut [[F32Vec<S>; 2]; 2],
        mut low: F32Vec<S>,
        mut high: F32Vec<S>,
    ) -> (F32Vec<S>, F32Vec<S>) {
        for (pair, state) in state[..Self::NUM_PAIRS].iter_mut().enumerate() {
            let previous_high = high.shift_in(state[1]);
            let new_low = Self::lift_low(simd, pair, low, previous_high + high);
            let previous_low = new_low.shift_in(state[0]);
            let new_high = Self::lift_high(simd, pair, previous_high, previous_low + new_low);
            *state = [new_low, high];
            (low, high) = (previous_low, new_high);
        }

        (low, high)
    }
}

struct Reversible53;

impl Wavelet for Reversible53 {
    const NUM_PAIRS: usize = 1;
    const LOW_GAIN: f32 = 1.0;
    const HIGH_GAIN: f32 = 1.0;

    #[inline(always)]
    fn lift_low<S: Simd>(_: S, _: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S> {
        sample - ((sum + 2.0) * 0.25).floor()
    }

    #[inline(always)]
    fn lift_high<S: Simd>(_: S, _: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S> {
        sample + (sum * 0.5).floor()
    }
}

struct Irreversible97;

impl Irreversible97 {
    const NEG_DELTA_BETA: [f32; 2] = [-0.443_506_87, 0.052_980_117];
    const NEG_GAMMA_ALPHA: [f32; 2] = [-0.882_911_1, 1.586_134_3];
    const KAPPA: f32 = 1.230_174_1;
}

impl Wavelet for Irreversible97 {
    const NUM_PAIRS: usize = 2;
    const LOW_GAIN: f32 = Self::KAPPA;
    const HIGH_GAIN: f32 = 1.0 / Self::KAPPA;

    #[inline(always)]
    fn lift_low<S: Simd>(simd: S, pair: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S> {
        sum.mul_add(F32Vec::splat(simd, Self::NEG_DELTA_BETA[pair]), sample)
    }

    #[inline(always)]
    fn lift_high<S: Simd>(simd: S, pair: usize, sample: F32Vec<S>, sum: F32Vec<S>) -> F32Vec<S> {
        sum.mul_add(F32Vec::splat(simd, Self::NEG_GAMMA_ALPHA[pair]), sample)
    }
}

// Lifts the rows as soon as possible, while the ones they need are still in the cache.
#[inline(always)]
fn synthesize<S: Simd, W: Wavelet>(
    simd: S,
    [ll, hl, lh, hh]: [&[f32]; 4],
    coefficients: &mut [f32],
    rect: IntRect,
    row_buffer: &mut [f32],
    cancel: Cancel<'_>,
) -> Result<()> {
    let width = rect.width() as usize;
    let height = rect.height() as usize;
    let first_is_high = !rect.y0.is_multiple_of(2);
    let mut filter = HorizontalFilter::new::<S, W>(rect, row_buffer);
    let mut low_rows = (ll, hl, W::LOW_GAIN);
    let mut high_rows = (lh, hh, W::HIGH_GAIN);

    // T.800 F.3.6: Signals of a single sample are not filtered.
    if height == 1 {
        let (low, high, _) = if first_is_high { high_rows } else { low_rows };
        filter.filter::<S, W>(simd, low, high, 1.0, coefficients);

        if first_is_high {
            for sample in coefficients {
                *sample *= 0.5;
            }
        }

        return Ok(());
    }

    for row in 0..height + 2 * W::NUM_PAIRS {
        cancel.check()?;

        let is_high = row.is_multiple_of(2) == first_is_high;

        if row < height {
            let (low, high, gain) = if is_high {
                &mut high_rows
            } else {
                &mut low_rows
            };
            filter.filter::<S, W>(
                simd,
                low.split_off(..filter.num_low).unwrap(),
                high.split_off(..width - filter.num_low).unwrap(),
                *gain,
                &mut coefficients[row * width..][..width],
            );
        }

        if is_high {
            for pair in 0..W::NUM_PAIRS.min(row / 2 + 1) {
                lift_rows::<S, W>(simd, coefficients, width, row - 2 * pair, pair);
            }
        }
    }

    Ok(())
}

// Lifts the two rows before `row`, which is a high-pass row and can be up to two rows past the end.
#[inline(always)]
fn lift_rows<S: Simd, W: Wavelet>(
    simd: S,
    coefficients: &mut [f32],
    width: usize,
    row: usize,
    pair: usize,
) {
    let height = coefficients.len() / width;

    let lift_low = {
        #[inline(always)]
        |sample, sum| W::lift_low(simd, pair, sample, sum)
    };
    let lift_high = {
        #[inline(always)]
        |sample, sum| W::lift_high(simd, pair, sample, sum)
    };

    if row < 3 || row >= height {
        if (1..=height).contains(&row) {
            lift_row(simd, coefficients, width, row - 1, lift_low);
        }

        if (2..height + 2).contains(&row) {
            lift_row(simd, coefficients, width, row - 2, lift_high);
        }

        return;
    }

    let (above, rest) = coefficients[(row - 3) * width..][..4 * width].split_at_mut(width);
    let (high, rest) = rest.split_at_mut(width);
    let (low, below) = rest.split_at_mut(width);

    for (((above, high), low), below) in above
        .chunks(S::LANES)
        .zip(high.chunks_mut(S::LANES))
        .zip(low.chunks_mut(S::LANES))
        .zip(below.chunks(S::LANES))
    {
        let old_high = load(simd, high);
        let new_low = lift_low(load(simd, low), old_high + load(simd, below));
        let new_high = lift_high(old_high, load(simd, above) + new_low);
        store(new_low, low);
        store(new_high, high);
    }
}

#[inline(always)]
fn lift_row<S: Simd>(
    simd: S,
    coefficients: &mut [f32],
    width: usize,
    row: usize,
    lift: impl Fn(F32Vec<S>, F32Vec<S>) -> F32Vec<S>,
) {
    let (above, rest) = coefficients.split_at_mut(row * width);
    let (current, below) = rest.split_at_mut(width);
    let above = above.rchunks_exact(width).next();
    let below = below.chunks_exact(width).next();
    // T.800 F.3.7: The signal is mirrored at its ends.
    let (first, second) = (above.or(below).unwrap(), below.or(above).unwrap());

    for ((current, first), second) in current
        .chunks_mut(S::LANES)
        .zip(first.chunks(S::LANES))
        .zip(second.chunks(S::LANES))
    {
        let lifted = lift(load(simd, current), load(simd, first) + load(simd, second));
        store(lifted, current);
    }
}

// How many samples a filter needs beyond the ends of a band, which T.800 F.3.7 mirrors.
const EXTENSION: usize = 2;

fn padded_band_len(width: usize) -> usize {
    (width / 2 + 1).next_multiple_of(MAX_SIMD_WIDTH) + 2 * MAX_SIMD_WIDTH
}

struct HorizontalFilter<'a> {
    num_low: usize,
    low_first: bool,
    warm_up: usize,
    low_start: usize,
    high_start: usize,
    // Pairs of a target and a source position, with the low-pass samples at the even ones.
    extension: [(usize, usize); 4 * EXTENSION],
    low: &'a mut [f32],
    high: &'a mut [f32],
    output: &'a mut [f32],
}

impl<'a> HorizontalFilter<'a> {
    #[inline(always)]
    fn new<S: Simd, W: Wavelet>(rect: IntRect, row_buffer: &'a mut [f32]) -> Self {
        let width = rect.width() as usize;
        let num_low = (rect.x1.div_ceil(2) - rect.x0.div_ceil(2)) as usize;
        let low_first = rect.x0.is_multiple_of(2);

        // The filter returns samples late. This makes it return the first one at the start of a vector.
        let warm_up = (EXTENSION + W::NUM_PAIRS).div_ceil(S::LANES);
        let high_start = warm_up * S::LANES - W::NUM_PAIRS;
        // A high-pass sample at the start gets paired with the mirrored low-pass sample before it.
        let low_start = high_start + usize::from(!low_first);

        let first = 2 * high_start + usize::from(!low_first);
        let last = first + width - 1;
        let period = 2 * (width - 1).max(1);
        let extension = core::array::from_fn(|i| {
            let distance = i / 2 + 1;
            let mirrored = (distance % period).min(period - distance % period);

            if i.is_multiple_of(2) {
                (first - distance, first + mirrored)
            } else {
                (last + distance, last - mirrored)
            }
        });

        let (low, rest) = row_buffer.split_at_mut(padded_band_len(width));
        let (high, output) = rest.split_at_mut(padded_band_len(width));

        Self {
            num_low,
            low_first,
            warm_up,
            low_start,
            high_start,
            extension,
            low,
            high,
            output,
        }
    }

    #[inline(always)]
    fn filter<S: Simd, W: Wavelet>(
        &mut self,
        simd: S,
        low: &[f32],
        high: &[f32],
        gain: f32,
        output: &mut [f32],
    ) {
        if let [sample] = output {
            *sample = gain * low.first().copied().unwrap_or_else(|| high[0] * 0.5);
            return;
        }

        self.low[self.low_start..][..low.len()].copy_from_slice(low);
        self.high[self.high_start..][..high.len()].copy_from_slice(high);

        for (target, source) in self.extension {
            let band = if target.is_multiple_of(2) {
                &mut *self.low
            } else {
                &mut *self.high
            };
            band[target / 2] = band[source / 2];
        }

        let low_gain = F32Vec::splat(simd, W::LOW_GAIN * gain);
        let high_gain = F32Vec::splat(simd, W::HIGH_GAIN * gain);
        let mut bands = self
            .low
            .chunks_exact(S::LANES)
            .zip(self.high.chunks_exact(S::LANES))
            .map(
                #[inline(always)]
                |(low, high)| {
                    (
                        F32Vec::from_slice(simd, low) * low_gain,
                        F32Vec::from_slice(simd, high) * high_gain,
                    )
                },
            );

        let mut state = [[F32Vec::splat(simd, 0.0); 2]; 2];

        for (low, high) in bands.by_ref().take(self.warm_up) {
            W::filter(simd, &mut state, low, high);
        }

        let len = output.len() + usize::from(!self.low_first);
        let target = if self.low_first {
            &mut *output
        } else {
            &mut self.output[..len]
        };

        for (target, (low, high)) in target.chunks_mut(2 * S::LANES).zip(bands) {
            let (low, high) = W::filter(simd, &mut state, low, high);

            if target.len() == 2 * S::LANES {
                low.store_interleaved_2(high, target);
            } else {
                let mut samples = [0.0; 2 * MAX_SIMD_WIDTH];
                low.store_interleaved_2(high, &mut samples);
                target.copy_from_slice(&samples[..target.len()]);
            }
        }

        if !self.low_first {
            output.copy_from_slice(&self.output[1..len]);
        }
    }
}

#[inline(always)]
fn load<S: Simd>(simd: S, samples: &[f32]) -> F32Vec<S> {
    if samples.len() == S::LANES {
        F32Vec::from_slice(simd, samples)
    } else {
        let mut padded = [0.0; MAX_SIMD_WIDTH];
        padded[..samples.len()].copy_from_slice(samples);
        F32Vec::from_slice(simd, &padded[..S::LANES])
    }
}

#[inline(always)]
fn store<S: Simd>(vector: F32Vec<S>, output: &mut [f32]) {
    if output.len() == S::LANES {
        vector.store(output);
    } else {
        let mut samples = [0.0; MAX_SIMD_WIDTH];
        vector.store(&mut samples);
        output.copy_from_slice(&samples[..output.len()]);
    }
}
