use alloc::vec::Vec;

use super::codestream::WaveletTransform;
use super::decode::{DecompositionStorage, Plane};
use super::rect::IntRect;
use crate::cancel::Cancel;
use crate::error::Result;
use crate::math::{F32Vec, Level, MAX_SIMD_WIDTH, Simd, dispatch};

pub(crate) fn apply(
    storage: &DecompositionStorage<'_>,
    row_buffer: &mut Vec<f32>,
    component_idx: usize,
    resolution_levels: u8,
    plane: &mut Plane<'_>,
    transform: WaveletTransform,
    cancel: Cancel<'_>,
) -> Result<()> {
    let decompositions = &storage.decompositions[storage.tile_decompositions[component_idx]
        .decompositions
        .clone()][..usize::from(resolution_levels) - 1];

    let Some(last) = decompositions.last() else {
        return Ok(());
    };

    let row_len = 4 * padded_band_len(last.rect.width() as usize);

    if row_buffer.len() < row_len {
        cancel.resize(row_buffer, row_len)?;
    }

    for decomposition in decompositions {
        let rect = decomposition.rect;

        if rect.width() == 0 || rect.height() == 0 {
            continue;
        }

        let (samples, stride) = plane.at(decomposition.position);

        dispatch!(Level::new(), simd => match transform {
            WaveletTransform::Reversible53 => {
                synthesize::<_, Reversible53>(simd, samples, stride, rect, row_buffer, cancel)
            }
            WaveletTransform::Irreversible97 => {
                synthesize::<_, Irreversible97>(simd, samples, stride, rect, row_buffer, cancel)
            }
        })?;
    }

    Ok(())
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
    samples: &mut [f32],
    stride: usize,
    rect: IntRect,
    row_buffer: &mut [f32],
    cancel: Cancel<'_>,
) -> Result<()> {
    let width = rect.width() as usize;
    let height = rect.height() as usize;
    let first_is_high = !rect.y0.is_multiple_of(2);
    let mut filter = HorizontalFilter::new::<S, W>(rect, row_buffer);

    // T.800 F.3.6: Signals of a single sample are not filtered.
    if height == 1 {
        let row = &mut samples[..width];
        filter.filter::<S, W>(simd, row, 1.0);

        if first_is_high {
            for sample in row {
                *sample *= 0.5;
            }
        }

        return Ok(());
    }

    for row in 0..height + 2 * W::NUM_PAIRS {
        cancel.check()?;

        let is_high = row.is_multiple_of(2) == first_is_high;

        if row < height {
            let gain = if is_high { W::HIGH_GAIN } else { W::LOW_GAIN };
            filter.filter::<S, W>(simd, &mut samples[row * stride..][..width], gain);
        }

        if is_high {
            for pair in 0..W::NUM_PAIRS.min(row / 2 + 1) {
                lift_rows::<S, W>(simd, samples, stride, width, height, row - 2 * pair, pair);
            }
        }
    }

    Ok(())
}

// Lifts the two rows before `row`, which is a high-pass row and can be up to two rows past the end.
#[inline(always)]
fn lift_rows<S: Simd, W: Wavelet>(
    simd: S,
    samples: &mut [f32],
    stride: usize,
    width: usize,
    height: usize,
    row: usize,
    pair: usize,
) {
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
            lift_row(simd, samples, stride, width, height, row - 1, lift_low);
        }

        if (2..height + 2).contains(&row) {
            lift_row(simd, samples, stride, width, height, row - 2, lift_high);
        }

        return;
    }

    let (above, rest) = samples[(row - 3) * stride..].split_at_mut(stride);
    let (high, rest) = rest.split_at_mut(stride);
    let (low, below) = rest.split_at_mut(stride);

    for (((above, high), low), below) in above[..width]
        .chunks(S::LANES)
        .zip(high[..width].chunks_mut(S::LANES))
        .zip(low[..width].chunks_mut(S::LANES))
        .zip(below[..width].chunks(S::LANES))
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
    samples: &mut [f32],
    stride: usize,
    width: usize,
    height: usize,
    row: usize,
    lift: impl Fn(F32Vec<S>, F32Vec<S>) -> F32Vec<S>,
) {
    let (above, rest) = samples.split_at_mut(row * stride);
    let (current, below) = rest.split_at_mut(if row + 1 < height { stride } else { width });
    let above = (row > 0).then(|| &above[(row - 1) * stride..][..width]);
    let below = (row + 1 < height).then(|| &below[..width]);
    // T.800 F.3.7: The signal is mirrored at its ends.
    let (first, second) = (above.or(below).unwrap(), below.or(above).unwrap());

    for ((current, first), second) in current[..width]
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
    fn filter<S: Simd, W: Wavelet>(&mut self, simd: S, row: &mut [f32], gain: f32) {
        if let [sample] = row {
            *sample *= if self.low_first { gain } else { 0.5 * gain };
            return;
        }

        let (low, high) = row.split_at(self.num_low);
        scale(
            simd,
            low,
            W::LOW_GAIN * gain,
            &mut self.low[self.low_start..],
        );

        scale(
            simd,
            high,
            W::HIGH_GAIN * gain,
            &mut self.high[self.high_start..],
        );

        for (target, source) in self.extension {
            let band = if target.is_multiple_of(2) {
                &mut *self.low
            } else {
                &mut *self.high
            };
            band[target / 2] = band[source / 2];
        }

        let mut bands = self
            .low
            .chunks_exact(S::LANES)
            .zip(self.high.chunks_exact(S::LANES))
            .map(
                #[inline(always)]
                |(low, high)| {
                    (
                        F32Vec::from_slice(simd, low),
                        F32Vec::from_slice(simd, high),
                    )
                },
            );

        let mut state = [[F32Vec::splat(simd, 0.0); 2]; 2];

        for (low, high) in bands.by_ref().take(self.warm_up) {
            W::filter(simd, &mut state, low, high);
        }

        let len = row.len() + usize::from(!self.low_first);
        let target = if self.low_first {
            &mut *row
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
            row.copy_from_slice(&self.output[1..len]);
        }
    }
}

// Writes full vectors, also beyond the end of the samples.
#[inline(always)]
fn scale<S: Simd>(simd: S, samples: &[f32], gain: f32, output: &mut [f32]) {
    let gain = F32Vec::splat(simd, gain);

    for (samples, output) in samples
        .chunks(S::LANES)
        .zip(output.chunks_exact_mut(S::LANES))
    {
        (load(simd, samples) * gain).store(output);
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
