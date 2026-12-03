//! A fast path for large baseline JPEGs whose restart intervals end at MCU
//! row boundaries.
//!
//! Each restart interval can be entropy-decoded on its own, because the DC
//! predictors are reset at every restart marker. This lets us
//! - decode only the rows that are actually needed ([`ImageDecodeParams::region`]),
//! - decode them in parallel, by assembling small, valid JPEG files that consist
//!   of the original headers and a range of restart intervals, and
//! - decode them at 1/2, 1/4 or 1/8 of the resolution (DCT scaling) if the
//!   image is shown much smaller ([`ImageDecodeParams::target_dimension`]).
//!
//! Whenever the file does not fit this scheme or anything fails, `decode`
//! returns `None` and the regular decoder takes over.

use crate::object::Dict;
use crate::object::dict::keys::COLOR_TRANSFORM;
use crate::object::stream::{FilterResult, ImageColorSpace, ImageData, ImageDecodeParams};
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// Below this size, the regular decoder is fast enough.
const MIN_PIXELS: u64 = 4_000_000;

pub(crate) fn decode(
    data: &[u8],
    params: &Dict<'_>,
    image_params: &ImageDecodeParams,
) -> Option<FilterResult<'static>> {
    if (image_params.width as u64) * (image_params.height as u64) < MIN_PIXELS {
        return None;
    }
    // A color transform other than the default needs the special handling of
    // the regular decoder.
    if params.get::<u8>(COLOR_TRANSFORM).is_some_and(|c| c != 1) {
        return None;
    }

    image_params.region?;
    let jpeg = Layout::parse(data)?;
    let (w, h) = (jpeg.width as u32, jpeg.height as u32);
    if w != image_params.width || h != image_params.height {
        return None;
    }
    if image_params
        .num_components
        .is_some_and(|n| n as usize != jpeg.components)
    {
        return None;
    }

    // Only used when a region was requested: the results may differ slightly
    // from the regular decoder (DCT scaling, resampling of the partial
    // image), so callers have to opt in.
    let [_, y0, _, y1] = image_params.region?;
    let (y0, y1) = (y0.min(h), y1.min(h));
    if y0 >= y1 {
        return None;
    }
    let den = scale_denominator(w, h, image_params.target_dimension);

    let rpi = jpeg.rows_per_interval;
    let first = (y0 / rpi) as usize;
    let last = (y1.div_ceil(rpi) as usize).min(jpeg.intervals.len());
    if first >= last {
        return None;
    }

    // Split into chunks; every chunk except the last has a multiple of `rpi`
    // rows, and `rpi` (8 or 16) is divisible by `den`, so the scaled chunks
    // fit together without gaps.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let count = last - first;
    let per_chunk = count.div_ceil(threads * 3).max(4);
    let chunks: Vec<Range<usize>> = (first..last)
        .step_by(per_chunk)
        .map(|s| s..(s + per_chunk).min(last))
        .collect();

    // Every chunk is decoded straight into its part of the output.
    let out_width = w.div_ceil(den);
    let row_len = out_width as usize * jpeg.components;
    let out_height: usize = chunks.iter().map(|r| jpeg.out_rows(r, den)).sum();
    let mut out = vec![0_u8; out_height * row_len];
    let mut parts = Vec::with_capacity(chunks.len());
    let mut rest = &mut out[..];
    for r in &chunks {
        let (part, tail) = rest.split_at_mut(jpeg.out_rows(r, den) * row_len);
        parts.push(Mutex::new(part));
        rest = tail;
    }

    let failed = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let workers = threads.min(chunks.len());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(range) = chunks.get(i) else { break };
                    let ok = match parts[i].lock() {
                        Ok(mut part) => jpeg.decode_range(range.clone(), den, &mut part).is_some(),
                        Err(_) => false,
                    };
                    if !ok {
                        failed.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    });
    drop(parts);
    if failed.load(Ordering::Relaxed) {
        return None;
    }
    let out_height = out_height as u32;

    let row0 = first as u32 * rpi;
    let row1 = (last as u32 * rpi).min(h);
    let region = (row0 != 0 || row1 != h).then_some([0, row0, w, row1]);

    Some(FilterResult {
        data: Cow::Owned(out),
        image_data: Some(ImageData {
            alpha: None,
            color_space: Some(if jpeg.components == 3 {
                ImageColorSpace::Rgb
            } else {
                ImageColorSpace::Gray
            }),
            bits_per_component: 8,
            width: out_width,
            height: out_height,
            region,
        }),
    })
}

/// The largest DCT scaling (1/8, 1/4, 1/2) that still yields at least the
/// target resolution.
fn scale_denominator(width: u32, height: u32, target: Option<(u32, u32)>) -> u32 {
    let Some((tw, th)) = target else { return 1 };
    [8, 4, 2]
        .into_iter()
        .find(|&d| width.div_ceil(d) >= tw.max(1) && height.div_ceil(d) >= th.max(1))
        .unwrap_or(1)
}

/// The structure of a suitable JPEG.
struct Layout<'a> {
    data: &'a [u8],
    /// Everything up to and including the SOS segment.
    header_end: usize,
    /// Offset of the height field in the SOF segment.
    height_pos: usize,
    width: u16,
    height: u16,
    components: usize,
    /// Pixel rows per restart interval.
    rows_per_interval: u32,
    /// Entropy-coded data of each restart interval, without the markers.
    intervals: Vec<Range<usize>>,
}

fn be16(data: &[u8], at: usize) -> Option<usize> {
    Some(((*data.get(at)? as usize) << 8) | *data.get(at + 1)? as usize)
}

impl<'a> Layout<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if data.get(..2)? != [0xFF, 0xD8] {
            return None;
        }
        let mut i = 2;
        let mut sof: Option<(usize, u16, u16, usize, u32, u32)> = None;
        let mut restart_interval = 0_u32;

        // Header segments up to the (single) scan.
        let header_end = loop {
            if *data.get(i)? != 0xFF {
                return None;
            }
            let marker = *data.get(i + 1)?;
            if marker == 0xFF {
                i += 1;
                continue;
            }
            let len = be16(data, i + 2)?;
            match marker {
                // Baseline and extended sequential Huffman.
                0xC0 | 0xC1 => {
                    let height = be16(data, i + 5)? as u16;
                    let width = be16(data, i + 7)? as u16;
                    let components = *data.get(i + 9)? as usize;
                    if components != 1 && components != 3 {
                        return None;
                    }
                    let (mut h_max, mut v_max) = (1, 1);
                    for c in 0..components {
                        let sampling = *data.get(i + 10 + 3 * c + 1)?;
                        h_max = h_max.max(sampling >> 4);
                        v_max = v_max.max(sampling & 15);
                    }
                    sof = Some((
                        i + 5,
                        width,
                        height,
                        components,
                        8 * h_max as u32,
                        8 * v_max as u32,
                    ));
                }
                // Progressive, lossless, arithmetic coding: not handled here.
                0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
                0xDD => restart_interval = be16(data, i + 4)? as u32,
                0xDA => {
                    // Only interleaved scans (all components in one scan).
                    let scan_components = *data.get(i + 4)? as usize;
                    if sof.is_none_or(|s| s.3 != scan_components) {
                        return None;
                    }
                    break i + 2 + len;
                }
                _ => {}
            }
            i += 2 + len;
        };

        let (height_pos, width, height, components, mcu_width, mcu_height) = sof?;
        if width == 0 || height == 0 {
            return None;
        }
        let mcus_per_row = (width as u32).div_ceil(mcu_width);
        if restart_interval == 0 || !restart_interval.is_multiple_of(mcus_per_row) {
            return None;
        }
        let rows_per_interval = restart_interval / mcus_per_row * mcu_height;

        // Split the entropy-coded data at the restart markers.
        let mut intervals = Vec::new();
        let mut start = header_end;
        let mut pos = header_end;
        let end_marker = loop {
            let j = pos + memchr_ff(data.get(pos..)?)?;
            let next = *data.get(j + 1)?;
            match next {
                0x00 => pos = j + 2,
                0xFF => pos = j + 1,
                0xD0..=0xD7 => {
                    intervals.push(start..j);
                    start = j + 2;
                    pos = start;
                }
                m => {
                    intervals.push(start..j);
                    break m;
                }
            }
        };
        // A second scan or anything else after the data: not a simple file.
        if end_marker != 0xD9 {
            return None;
        }
        let expected = (height as u32).div_ceil(rows_per_interval) as usize;
        if intervals.len() != expected {
            return None;
        }

        Some(Self {
            data,
            header_end,
            height_pos,
            width,
            height,
            components,
            rows_per_interval,
            intervals,
        })
    }

    /// A valid JPEG file containing only the restart intervals `range`.
    fn mini_jpeg(&self, range: Range<usize>) -> (Vec<u8>, u16) {
        let first_row = range.start as u32 * self.rows_per_interval;
        let end_row = (range.end as u32 * self.rows_per_interval).min(self.height as u32);
        let rows = (end_row - first_row) as u16;

        let size: usize = self.intervals[range.clone()]
            .iter()
            .map(|r| r.len() + 2)
            .sum();
        let mut out = Vec::with_capacity(self.header_end + size + 2);
        out.extend_from_slice(&self.data[..self.header_end]);
        out[self.height_pos..self.height_pos + 2].copy_from_slice(&rows.to_be_bytes());
        for (k, interval) in self.intervals[range].iter().enumerate() {
            if k > 0 {
                out.extend_from_slice(&[0xFF, 0xD0 + ((k - 1) % 8) as u8]);
            }
            out.extend_from_slice(&self.data[interval.clone()]);
        }
        out.extend_from_slice(&[0xFF, 0xD9]);
        (out, rows)
    }

    /// Output rows for the restart intervals `range` at a scale of `1/den`.
    fn out_rows(&self, range: &Range<usize>, den: u32) -> usize {
        let rows = (range.end as u32 * self.rows_per_interval).min(self.height as u32)
            - range.start as u32 * self.rows_per_interval;
        rows.div_ceil(den) as usize
    }

    /// Decodes the restart intervals `range` at a scale of `1/den` into `out`.
    ///
    /// With vertical chroma subsampling, decoders interpolate chroma across
    /// MCU rows. So one interval of context is decoded above and below and
    /// cut off again; the result then matches a full decode exactly.
    fn decode_range(&self, range: Range<usize>, den: u32, out: &mut [u8]) -> Option<()> {
        let context = usize::from(self.rows_per_interval > 8);
        let before = context.min(range.start);
        let after = context.min(self.intervals.len() - range.end);
        let wanted_rows = self.out_rows(&range, den);
        let (jpeg, rows) = self.mini_jpeg(range.start - before..range.end + after);

        let out_width = (self.width as u32).div_ceil(den) as usize;
        let out_rows = (rows as u32).div_ceil(den) as usize;
        let row_len = out_width * self.components;
        // Rows of the context before (a multiple of `den`, see `decode`).
        let skip = before * (self.rows_per_interval / den) as usize;
        if out.len() != wanted_rows * row_len || skip + wanted_rows > out_rows {
            return None;
        }
        let direct = before == 0 && after == 0;

        if den == 1 {
            let colorspace = if self.components == 3 {
                ColorSpace::RGB
            } else {
                ColorSpace::Luma
            };
            let options = DecoderOptions::default()
                .set_max_width(u16::MAX as usize)
                .set_max_height(u16::MAX as usize)
                .jpeg_set_out_colorspace(colorspace);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(&jpeg[..]), options);
            if direct {
                decoder.decode_headers().ok()?;
                if decoder.output_buffer_size()? != out.len() {
                    return None;
                }
                decoder.decode_into(out).ok()?;
            } else {
                let decoded = decoder.decode().ok()?;
                if decoded.len() != out_rows * row_len {
                    return None;
                }
                out.copy_from_slice(&decoded[skip * row_len..(skip + wanted_rows) * row_len]);
            }
        } else {
            let mut decoder = jpeg_decoder::Decoder::new(&jpeg[..]);
            let (w, h) = decoder.scale(out_width as u16, out_rows as u16).ok()?;
            if (w as usize, h as usize) != (out_width, out_rows) {
                return None;
            }
            let pixels = decoder.decode().ok()?;
            let format = decoder.info()?.pixel_format;
            let ok = matches!(
                (self.components, format),
                (3, jpeg_decoder::PixelFormat::RGB24) | (1, jpeg_decoder::PixelFormat::L8)
            );
            if !ok || pixels.len() != out_rows * row_len {
                return None;
            }
            out.copy_from_slice(&pixels[skip * row_len..(skip + wanted_rows) * row_len]);
        }
        Some(())
    }
}

fn memchr_ff(data: &[u8]) -> Option<usize> {
    data.iter().position(|&b| b == 0xFF)
}

#[cfg(test)]
mod tests {
    use super::{decode, scale_denominator};
    use crate::object::Dict;
    use crate::object::stream::ImageDecodeParams;
    use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

    #[test]
    fn scale_choice() {
        assert_eq!(scale_denominator(14043, 9934, None), 1);
        assert_eq!(scale_denominator(14043, 9934, Some((1700, 1200))), 8);
        assert_eq!(scale_denominator(14043, 9934, Some((3000, 2000))), 4);
        assert_eq!(scale_denominator(14043, 9934, Some((14043, 9934))), 1);
        assert_eq!(scale_denominator(14043, 9934, Some((20000, 15000))), 1);
    }

    const W: u16 = 2400;
    const H: u16 = 1800;

    /// A busy test image (so that every block has AC coefficients) as JPEG
    /// with one restart interval per MCU row.
    fn jpeg(components: usize, sampling: SamplingFactor, mcu: u16) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(W as usize * H as usize * components);
        for y in 0..H as u32 {
            for x in 0..W as u32 {
                let v = (x * 7 + y * 3) ^ (x * y / 97);
                pixels.extend(
                    [v as u8, (v >> 3) as u8 ^ y as u8, (x + y) as u8][..components].iter(),
                );
            }
        }
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, 85);
        encoder.set_sampling_factor(sampling);
        encoder.set_restart_interval(W.div_ceil(mcu));
        let color = if components == 3 {
            ColorType::Rgb
        } else {
            ColorType::Luma
        };
        encoder.encode(&pixels, W, H, color).unwrap();
        out
    }

    fn params(
        components: u8,
        region: Option<[u32; 4]>,
        target: Option<(u32, u32)>,
    ) -> ImageDecodeParams {
        ImageDecodeParams {
            num_components: Some(components),
            width: W as u32,
            height: H as u32,
            region,
            target_dimension: target,
            ..Default::default()
        }
    }

    fn check(components: usize, sampling: SamplingFactor, mcu: u16) {
        let data = jpeg(components, sampling, mcu);
        let dict = Dict::default();
        let n = components as u8;

        // Without a region, the fast path is not used.
        assert!(decode(&data, &dict, &params(n, None, None)).is_none());
        let full = super::super::dct::decode(&data, &dict, &params(n, None, None)).unwrap();

        // Whole image in strips: identical to the regular decoder.
        let all = [0, 0, W as u32, H as u32];
        let strips = decode(&data, &dict, &params(n, Some(all), None)).unwrap();
        let info = strips.image_data.as_ref().unwrap();
        assert_eq!(
            (info.width, info.height, info.region),
            (W as u32, H as u32, None)
        );
        assert!(
            strips.data.as_ref() == full.data.as_ref(),
            "strips differ from full decode"
        );

        // Part of the image: rows rounded out to whole MCU rows, same pixels.
        let part = decode(&data, &dict, &params(n, Some([100, 500, 900, 777]), None)).unwrap();
        let info = part.image_data.as_ref().unwrap();
        let [_, y0, _, y1] = info.region.unwrap();
        assert!(y0 <= 500 && y1 >= 777 && y0 % mcu as u32 == 0);
        let row = W as usize * components;
        assert_eq!(info.height, y1 - y0);
        assert!(part.data.as_ref() == &full.data[y0 as usize * row..y1 as usize * row]);

        // Reduced resolution.
        let small = decode(&data, &dict, &params(n, Some(all), Some((300, 225)))).unwrap();
        let info = small.image_data.as_ref().unwrap();
        assert_eq!((info.width, info.height), (300, 225));
        assert_eq!(small.data.len(), 300 * 225 * components);
    }

    #[test]
    fn rgb_444() {
        check(3, SamplingFactor::F_1_1, 8);
    }

    #[test]
    fn rgb_420() {
        check(3, SamplingFactor::F_2_2, 16);
    }

    #[test]
    fn gray() {
        check(1, SamplingFactor::F_1_1, 8);
    }
}
