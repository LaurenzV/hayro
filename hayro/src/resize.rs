//! Resizing of images with a Hermite filter.

use fearless_simd::{
    Bytes, Level, Simd, SimdBase, SimdInto, i16x8, i16x16, i32x4, u8x16, u8x32, u16x8, u16x16,
    u64x2,
};

// The vertical weights are split into 8 high and 3 low bits, so that both products fit into a `u16`.
const LOW_BITS: u32 = 3;
const VERTICAL_SUM: i32 = 255 << LOW_BITS;
// Makes up for the vertical weights adding up to 255 instead of 256, so that 255 stays 255.
const HORIZONTAL_SUM: i32 = (1 << 14) * 256 / 255;
// Reading more rows at once is slow, and the low parts of the sums overflow after 36.
const ROWS_PER_BATCH: usize = 16;
const CHUNK_LEN: usize = 64;
// The horizontal pass computes 8 gray or 4 RGB pixels at once.
const MAX_GROUP_LEN: usize = 8;

type Size = (u32, u32);

// Short kernels get their number of blocks as a constant, so that their loops are unrolled.
macro_rules! filter_line {
    ($filter:ident, $level:expr, $kernels:expr, [$($blocks:literal),*]) => {
        |line: &[i16], out: &mut [u8]| {
            fearless_simd::dispatch!($level, simd => match $kernels.blocks {
                $($blocks => $filter::<_, $blocks>(simd, line, $kernels, out),)*
                _ => $filter::<_, 0>(simd, line, $kernels, out),
            })
        }
    };
}

pub(crate) fn resize_luma(level: Level, data: &[u8], from: Size, to: Size) -> Vec<u8> {
    if let Some(size) = intermediate_size(from, to) {
        let data = resize_luma(level, data, from, size);

        return resize_luma(level, &data, size, to);
    }

    let kernels = &Kernels::<4>::new(from.0, to.0, |weights| weights);
    let filter = filter_line!(filter_luma, level, kernels, [1, 2]);

    resize::<1, 1>(level, data, from, to, kernels.max_len, filter)
}

pub(crate) fn resize_rgb_to_rgba(level: Level, data: &[u8], from: Size, to: Size) -> Vec<u8> {
    if let Some(size) = intermediate_size(from, to) {
        let data = resize_rgb_to_rgba(level, data, from, size);

        // Only the height changes, so the channels can be treated as separate gray pixels.
        return resize_luma(level, &data, (size.0 * 4, size.1), (to.0 * 4, to.1));
    }

    let kernels = &Kernels::<8>::new(from.0, to.0, |[a, b]: [i16; 2]| [a, b, a, b, a, b, a, b]);
    let filter = filter_line!(filter_rgb, level, kernels, [1, 2, 3, 4]);

    resize::<3, 4>(level, data, from, to, kernels.max_len, filter)
}

// Every output row filters a full input row horizontally. If the width shrinks a lot while the
// height grows, it's much faster to shrink the width first and enlarge the height afterwards.
fn intermediate_size(from: Size, to: Size) -> Option<Size> {
    (to.0 < from.0 / 4 && to.1 > from.1).then_some((to.0, from.1))
}

fn resize<const IN: usize, const OUT: usize>(
    level: Level,
    data: &[u8],
    (width, height): Size,
    (new_width, new_height): Size,
    max_kernel_len: usize,
    filter_line: impl Fn(&[i16], &mut [u8]),
) -> Vec<u8> {
    let row_len = width as usize * IN;
    let row_chunks = row_len.div_ceil(CHUNK_LEN);
    let padding = max_kernel_len * IN + 2;
    let mut line = vec![[0; CHUNK_LEN]; (row_len + padding).div_ceil(CHUNK_LEN)];
    let mut out = vec![0; new_width as usize * new_height as usize * OUT];

    for (row, out) in out.chunks_exact_mut(new_width as usize * OUT).enumerate() {
        let taps = Taps::new(height, new_height, row, VERTICAL_SUM);
        let rows = &data[taps.start * row_len..][..taps.weights.len() * row_len];

        fearless_simd::dispatch!(level, simd => {
            filter_rows(simd, rows, row_len, &taps.weights, &mut line[..row_chunks]);
        });

        filter_line(line.as_flattened(), out);
    }

    out
}

struct Taps {
    start: usize,
    weights: Vec<i16>,
}

impl Taps {
    fn new(from: u32, to: u32, index: usize, sum: i32) -> Self {
        let ratio = from as f64 / to as f64;
        let radius = ratio.max(1.0);
        let center = (index as f64 + 0.5) * ratio;
        let start = (center - radius + 0.5).max(0.0) as usize;
        let end = ((center + radius - 0.5).ceil() as usize).min(from as usize);

        let weight = |pixel: usize| {
            let t = ((pixel as f64 + 0.5 - center).abs() / radius).min(1.0);

            // Hermite has no negative weights, so premultiplied colors never exceed their alpha.
            1.0 + t * t * (2.0 * t - 3.0)
        };
        let scale = sum as f64 / (start..end).map(weight).sum::<f64>();
        let mut exact = 0.0;
        let mut rounded = 0;

        // Rounding the running total keeps the sum of the weights exact.
        let weights = (start..end)
            .map(|pixel| {
                exact += weight(pixel) * scale;
                let previous = rounded;
                rounded = exact.round() as i32;

                (rounded - previous) as i16
            })
            .collect();

        Self { start, weights }
    }
}

struct Kernels<const N: usize> {
    // On 64-bit targets, adding a length to a `u32` can't overflow, which saves a check.
    starts: Vec<u32>,
    weights: Vec<[i16; N]>,
    blocks: usize,
    max_len: usize,
}

impl<const N: usize> Kernels<N> {
    fn new<const LEN: usize>(from: u32, to: u32, arrange: impl Fn([i16; LEN]) -> [i16; N]) -> Self {
        let taps = (0..to as usize)
            .map(|index| Taps::new(from, to, index, HORIZONTAL_SUM))
            .collect::<Vec<_>>();

        let max_len = taps.iter().map(|t| t.weights.len()).max().unwrap_or(1);
        let blocks = max_len.div_ceil(LEN);
        let padded_len = taps.len().next_multiple_of(MAX_GROUP_LEN);
        let mut starts = taps.iter().map(|t| t.start as u32).collect::<Vec<_>>();
        let mut weights = Vec::with_capacity(padded_len * blocks);

        for taps in &taps {
            weights.extend((0..blocks).map(|block| {
                arrange(std::array::from_fn(|i| {
                    taps.weights.get(block * LEN + i).copied().unwrap_or(0)
                }))
            }));
        }

        starts.resize(padded_len, 0);
        weights.resize(padded_len * blocks, [0; N]);

        Self {
            starts,
            weights,
            blocks,
            max_len: blocks * LEN,
        }
    }
}

#[inline(always)]
fn filter_rows<S: Simd>(
    simd: S,
    rows: &[u8],
    row_len: usize,
    weights: &[i16],
    line: &mut [[i16; CHUNK_LEN]],
) {
    // Each batch rounds down, so rows without weight are skipped to keep their number low.
    let mut rows = rows
        .chunks_exact(row_len)
        .zip(weights)
        .filter(|(_, weight)| **weight != 0)
        .peekable();

    let mut is_first = true;

    while rows.peek().is_some() {
        let mut chunks = [&[] as &[[u8; CHUNK_LEN]]; ROWS_PER_BATCH];
        let mut tails = [[0; CHUNK_LEN]; ROWS_PER_BATCH];
        let mut split_weights = [[u8x16::splat(simd, 0); 2]; ROWS_PER_BATCH];
        let mut batch_len = 0;

        for (row, weight) in rows.by_ref().take(ROWS_PER_BATCH) {
            let (row_chunks, row_tail) = row.as_chunks();
            chunks[batch_len] = row_chunks;
            tails[batch_len][..row_tail.len()].copy_from_slice(row_tail);
            split_weights[batch_len] = [
                u8x16::splat(simd, (weight >> LOW_BITS) as u8),
                u8x16::splat(simd, (weight & ((1 << LOW_BITS) - 1)) as u8),
            ];

            batch_len += 1;
        }

        let is_last = rows.peek().is_none();
        let split_weights = &split_weights[..batch_len];

        for (index, out) in line.iter_mut().enumerate() {
            let mut high = [u16x16::splat(simd, 0); 4];
            let mut low = high;

            for ((chunks, tail), [high_weight, low_weight]) in
                chunks.iter().zip(&tails).zip(split_weights)
            {
                let chunk = chunks.get(index).unwrap_or(tail);
                let high_weight = simd.combine_u8x16(*high_weight, *high_weight);
                let low_weight = simd.combine_u8x16(*low_weight, *low_weight);
                let a = u8x32::from_slice(simd, &chunk[..32]);
                let b = u8x32::from_slice(simd, &chunk[32..]);
                let (h0, h1) = simd.widening_mul_u8x32(a, high_weight);
                let (h2, h3) = simd.widening_mul_u8x32(b, high_weight);
                let (l0, l1) = simd.widening_mul_u8x32(a, low_weight);
                let (l2, l3) = simd.widening_mul_u8x32(b, low_weight);

                high[0] += h0;
                high[1] += h1;
                high[2] += h2;
                high[3] += h3;
                low[0] += l0;
                low[1] += l1;
                low[2] += l2;
                low[3] += l3;
            }

            for (high, low) in high.iter_mut().zip(low) {
                *high += low >> LOW_BITS;
            }

            if !is_first {
                for (sum, out) in high.iter_mut().zip(out.as_chunks::<16>().0) {
                    *sum += i16x16::from_slice(simd, out).bitcast::<u16x16<S>>();
                }
            }

            if is_last {
                for sum in &mut high {
                    *sum >>= 1;
                }
            }

            for (sum, out) in high.iter().zip(out.as_chunks_mut::<16>().0) {
                sum.bitcast::<i16x16<S>>().store_slice(out);
            }
        }

        is_first = false;
    }
}

// `BLOCKS` is the number of blocks of each kernel, or 0 if it's only known at runtime.
#[inline(always)]
fn filter_luma<S: Simd, const BLOCKS: usize>(
    simd: S,
    line: &[i16],
    kernels: &Kernels<4>,
    out: &mut [u8],
) {
    let blocks = if BLOCKS == 0 { kernels.blocks } else { BLOCKS };
    let join = {
        #[inline(always)]
        |a: &[i16; 4], b: &[i16; 4]| -> i16x8<S> {
            u64x2::from_slice(simd, &[bytemuck::cast(*a), bytemuck::cast(*b)]).bitcast()
        }
    };

    let two_pixels = {
        #[inline(always)]
        |starts: &[u32], weights: &[[i16; 4]]| {
            let (a, b) = (starts[0] as usize, starts[1] as usize);
            let a = line[a..a + blocks * 4].as_chunks::<4>().0;
            let b = line[b..b + blocks * 4].as_chunks::<4>().0;
            let (a_weights, b_weights) = weights.split_at(blocks);
            let mut sums = PairSums::new(simd);

            for (((a, b), a_weight), b_weight) in a.iter().zip(b).zip(a_weights).zip(b_weights) {
                sums.add_products(simd, join(a, b), join(a_weight, b_weight));
            }

            sums.finish(simd)
        }
    };

    let four_pixels = {
        #[inline(always)]
        |starts: &[u32], weights: &[[i16; 4]]| {
            let (first, second) = weights.split_at(2 * blocks);
            let a = two_pixels(&starts[..2], first);
            let b = two_pixels(&starts[2..], second);

            add_pairs(simd, a, b)
        }
    };

    for_each_group::<8, 8, 4>(kernels, blocks, out, {
        #[inline(always)]
        |starts, weights, out: &mut [u8; 8]| {
            let (first, second) = weights.split_at(4 * blocks);
            let sums = to_bytes(
                simd,
                four_pixels(&starts[..4], first),
                four_pixels(&starts[4..], second),
            );

            let bytes = simd.relaxed_narrow_u16x8(sums, sums).bitcast::<u64x2<S>>();
            *out = bytes[0].to_ne_bytes();
        }
    });
}

#[inline(always)]
fn filter_rgb<S: Simd, const BLOCKS: usize>(
    simd: S,
    line: &[i16],
    kernels: &Kernels<8>,
    out: &mut [u8],
) {
    let blocks = if BLOCKS == 0 { kernels.blocks } else { BLOCKS };
    let pair_channels: u8x16<S> =
        [0, 1, 6, 7, 2, 3, 8, 9, 4, 5, 10, 11, 255, 255, 255, 255].simd_into(simd);

    let opaque: u8x16<S> = [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255].simd_into(simd);
    let pixel = {
        #[inline(always)]
        |start: u32, weights: &[[i16; 8]]| {
            let start = start as usize * 3;
            let line = &line[start..start + blocks * 6 + 2];
            let mut sums = PairSums::new(simd);

            for (pixels, weights) in line.windows(8).step_by(6).zip(weights) {
                let pixels = i16x8::from_slice(simd, pixels);
                let pixels = simd.swizzle_dyn_precise_i16x8(pixels, pair_channels);
                sums.add_products(simd, pixels, i16x8::from_slice(simd, weights));
            }

            sums.finish(simd)
        }
    };

    for_each_group::<4, 16, 8>(kernels, blocks, out, {
        #[inline(always)]
        |starts, weights, out: &mut [u8; 16]| {
            let (first, second) = weights.split_at(2 * blocks);
            let a = to_bytes(
                simd,
                pixel(starts[0], &first[..blocks]),
                pixel(starts[1], &first[blocks..]),
            );

            let b = to_bytes(
                simd,
                pixel(starts[2], &second[..blocks]),
                pixel(starts[3], &second[blocks..]),
            );

            (simd.relaxed_narrow_u16x8(a, b) | opaque).store_slice(out);
        }
    });
}

#[inline(always)]
fn for_each_group<const PIXELS: usize, const BYTES: usize, const N: usize>(
    kernels: &Kernels<N>,
    blocks: usize,
    out: &mut [u8],
    f: impl Fn(&[u32; PIXELS], &[[i16; N]], &mut [u8; BYTES]),
) {
    let (groups, tail) = out.as_chunks_mut::<BYTES>();
    let starts = kernels.starts.as_chunks::<PIXELS>().0.iter();
    let mut kernels = starts.zip(kernels.weights.chunks_exact(PIXELS * blocks));

    for (out, (starts, weights)) in groups.iter_mut().zip(&mut kernels) {
        f(starts, weights, out);
    }

    if !tail.is_empty()
        && let Some((starts, weights)) = kernels.next()
    {
        let mut bytes = [0; BYTES];
        f(starts, weights, &mut bytes);
        tail.copy_from_slice(&bytes[..tail.len()]);
    }
}

struct PairSums<S: Simd>([i32x4<S>; 2]);

impl<S: Simd> PairSums<S> {
    // AArch64 can add a product to a sum in one instruction, but not adjacent products.
    const ADD_PAIRS_LAST: bool = cfg!(target_arch = "aarch64");

    #[inline(always)]
    fn new(simd: S) -> Self {
        Self([i32x4::splat(simd, 0); 2])
    }

    #[inline(always)]
    fn add_products(&mut self, simd: S, a: i16x8<S>, b: i16x8<S>) {
        if Self::ADD_PAIRS_LAST {
            let (low, high) = simd.widening_mul_i16x8(a, b);
            self.0[0] += low;
            self.0[1] += high;
        } else {
            self.0[0] += simd.pairwise_dot_product_i16x8(a, b);
        }
    }

    #[inline(always)]
    fn finish(self, simd: S) -> i32x4<S> {
        let [a, b] = self.0;

        if Self::ADD_PAIRS_LAST {
            add_pairs(simd, a, b)
        } else {
            a
        }
    }
}

#[inline(always)]
fn add_pairs<S: Simd>(simd: S, a: i32x4<S>, b: i32x4<S>) -> i32x4<S> {
    simd.unzip_low_i32x4(a, b) + simd.unzip_high_i32x4(a, b)
}

#[inline(always)]
fn to_bytes<S: Simd>(simd: S, a: i32x4<S>, b: i32x4<S>) -> u16x8<S> {
    let sums = simd.relaxed_narrow_i32x4(a >> 14, b >> 14);

    ((sums + i16x8::splat(simd, 64)) >> 7).bitcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Around the chunk, batch and group lengths, and with short and long kernels.
    const SIZES: [(Size, Size); 7] = [
        ((1, 1), (1, 1)),
        ((63, 15), (62, 7)),
        ((64, 16), (9, 1)),
        ((65, 17), (8, 2)),
        ((129, 33), (3, 5)),
        ((100, 3), (20, 5)),
        ((3, 100), (10, 50)),
    ];

    fn resize_row(row: &[u8], new_width: u32) -> Vec<u8> {
        resize_luma(Level::new(), row, (row.len() as u32, 1), (new_width, 1))
    }

    fn resize_column(column: &[u8], new_height: u32) -> Vec<u8> {
        let size = (1, column.len() as u32);

        resize_luma(Level::new(), column, size, (1, new_height))
    }

    fn noise(len: u32) -> Vec<u8> {
        let mut state = 1_u32;

        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn same_size_changes_nothing() {
        let row = [0, 1, 50, 254, 255, 128, 3];

        assert_eq!(resize_row(&row, 7), row);
        assert_eq!(resize_column(&row, 7), row);
    }

    #[test]
    fn halving_an_edge() {
        // The weights are 5/64, 27/64, 27/64 and 5/64, and 255 * 5/64 is 20.
        let edge = [0, 0, 0, 0, 255, 255, 255, 255];
        let expected = [0, 20, 235, 255];

        assert_eq!(resize_row(&edge, 4), expected);
        assert_eq!(resize_column(&edge, 4), expected);
    }

    #[test]
    fn doubling_an_edge() {
        // The weights are 27/32 and 5/32, and 255 * 5/32 is 40.
        assert_eq!(resize_column(&[0, 255], 4), [0, 40, 215, 255]);
    }

    #[test]
    fn gradient_stays_a_gradient() {
        let gradient = (0..=255).collect::<Vec<u8>>();

        for new_len in [255, 200, 100, 65, 64, 63, 20] {
            let ratio = 256.0 / new_len as f64;

            for out in [
                resize_row(&gradient, new_len),
                resize_column(&gradient, new_len),
            ] {
                // The outermost pixels lack neighbors on one side.
                let inner = out.iter().enumerate().skip(1).take(out.len() - 2);

                for (index, value) in inner {
                    let expected = (index as f64 + 0.5) * ratio - 0.5;

                    assert!((*value as f64 - expected).abs() <= 1.0);
                }
            }
        }
    }

    #[test]
    fn uniform_color_stays_the_same() {
        for (from, to) in [
            ((50, 30), (20, 10)),
            ((1000, 1), (1, 1)),
            ((1, 300), (1, 1)),
            ((1, 65535), (1, 1)),
            ((1000, 1), (1, 3)),
        ] {
            for value in [0, 1, 127, 254, 255] {
                let data = vec![value; from.0 as usize * from.1 as usize];
                let out = resize_luma(Level::new(), &data, from, to);

                assert_eq!(out, vec![value; to.0 as usize * to.1 as usize]);
            }
        }
    }

    #[test]
    fn rgb_channels_are_resized_like_separate_images() {
        let channel = |data: &[u8], index: usize, count: usize| {
            data.iter()
                .skip(index)
                .step_by(count)
                .copied()
                .collect::<Vec<_>>()
        };

        for (from, to) in SIZES {
            let rgb = noise(from.0 * from.1 * 3);
            let rgba = resize_rgb_to_rgba(Level::new(), &rgb, from, to);

            for index in 0..3 {
                let expected = resize_luma(Level::new(), &channel(&rgb, index, 3), from, to);

                assert_eq!(channel(&rgba, index, 4), expected);
            }

            assert!(channel(&rgba, 3, 4).iter().all(|alpha| *alpha == 255));
        }
    }

    #[test]
    fn simd_levels_agree() {
        for (from, to) in SIZES {
            let data = noise(from.0 * from.1 * 3);
            let gray = &data[..(from.0 * from.1) as usize];
            let [simd, baseline] = [Level::new(), Level::baseline()].map(|level| {
                (
                    resize_luma(level, gray, from, to),
                    resize_rgb_to_rgba(level, &data, from, to),
                )
            });

            assert_eq!(simd, baseline);
        }
    }
}
