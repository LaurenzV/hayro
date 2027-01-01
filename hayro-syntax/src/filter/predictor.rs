use crate::object::Dict;
use crate::object::dict::keys::{BITS_PER_COMPONENT, COLORS, COLUMNS, PREDICTOR};
use alloc::vec;
use alloc::vec::Vec;

pub(crate) fn apply(data: Vec<u8>, params: &Dict<'_>) -> Option<Vec<u8>> {
    let predictor = params.get::<u32>(PREDICTOR).unwrap_or(1);

    if predictor == 1 {
        return Some(data);
    }

    let colors = params.get::<usize>(COLORS).unwrap_or(1);
    let bits_per_component = params.get::<usize>(BITS_PER_COMPONENT).unwrap_or(8);
    let columns = params.get::<usize>(COLUMNS).unwrap_or(1);

    if !matches!(bits_per_component, 1 | 2 | 4 | 8 | 16) {
        return None;
    }

    let bits_per_pixel = colors.checked_mul(bits_per_component)?;
    let row_len = columns.checked_mul(bits_per_pixel)?.div_ceil(8);

    if row_len == 0 {
        return None;
    }

    match predictor {
        2 => Some(tiff(data, colors, bits_per_component, columns, row_len)),
        10..=15 => Some(png(data, bits_per_pixel.div_ceil(8), row_len)),
        _ => None,
    }
}

fn tiff(
    mut data: Vec<u8>,
    colors: usize,
    bits_per_component: usize,
    columns: usize,
    row_len: usize,
) -> Vec<u8> {
    let zeros = vec![0; row_len.min(data.len())];

    for row in data.chunks_mut(row_len) {
        match bits_per_component {
            8 => unfilter_row(colors, &zeros, row, left),
            16 => {
                let distance = 2 * colors;

                for i in (distance..row.len() - 1).step_by(2) {
                    let left = u16::from_be_bytes([row[i - distance], row[i - distance + 1]]);
                    let value = u16::from_be_bytes([row[i], row[i + 1]]).wrapping_add(left);
                    row[i..i + 2].copy_from_slice(&value.to_be_bytes());
                }
            }
            _ => {
                let per_byte = 8 / bits_per_component;
                let mask = (1_u8 << bits_per_component) - 1;
                let shift = |k: usize| 8 - bits_per_component * (k % per_byte + 1);
                let num_components = (columns * colors).min(row.len() * per_byte);

                for k in colors..num_components {
                    let left = row[(k - colors) / per_byte] >> shift(k - colors);
                    let byte = &mut row[k / per_byte];
                    let value = (*byte >> shift(k)).wrapping_add(left) & mask;
                    *byte = (*byte & !(mask << shift(k))) | (value << shift(k));
                }
            }
        }
    }

    data
}

fn png(mut data: Vec<u8>, bytes_per_pixel: usize, row_len: usize) -> Vec<u8> {
    let zeros = vec![0; row_len.min(data.len())];
    let mut src = 0;
    let mut dst = 0;

    while src < data.len() {
        let filter = data[src];
        let len = row_len.min(data.len() - src - 1);
        data.copy_within(src + 1..src + 1 + len, dst);

        let (done, rest) = data.split_at_mut(dst);

        let previous = if dst == 0 {
            &zeros
        } else {
            &done[dst - row_len..]
        };

        let row = &mut rest[..len];

        match filter {
            1 => unfilter_row(bytes_per_pixel, previous, row, left),
            2 => {
                for (value, above) in row.iter_mut().zip(previous) {
                    *value = value.wrapping_add(*above);
                }
            }
            3 => unfilter_row(bytes_per_pixel, previous, row, average),
            4 => unfilter_row(bytes_per_pixel, previous, row, paeth),
            _ => {}
        }

        src += row_len + 1;
        dst += len;
    }

    data.truncate(dst);

    data
}

fn unfilter_row(
    bytes_per_pixel: usize,
    previous: &[u8],
    row: &mut [u8],
    predict: impl Fn(u8, u8, u8) -> u8,
) {
    let done = match bytes_per_pixel {
        1 => unfilter_pixels::<1>(previous, row, &predict),
        2 => unfilter_pixels::<2>(previous, row, &predict),
        3 => unfilter_pixels::<3>(previous, row, &predict),
        4 => unfilter_pixels::<4>(previous, row, &predict),
        6 => unfilter_pixels::<6>(previous, row, &predict),
        8 => unfilter_pixels::<8>(previous, row, &predict),
        _ => 0,
    };

    for i in done..row.len() {
        let (left, above_left) = match i.checked_sub(bytes_per_pixel) {
            Some(i) => (row[i], previous[i]),
            None => (0, 0),
        };

        row[i] = row[i].wrapping_add(predict(left, previous[i], above_left));
    }
}

fn unfilter_pixels<const N: usize>(
    previous: &[u8],
    row: &mut [u8],
    predict: impl Fn(u8, u8, u8) -> u8,
) -> usize {
    let (pixels, _) = row.as_chunks_mut::<N>();
    let (above_pixels, _) = previous.as_chunks::<N>();
    let mut left = [0; N];
    let mut above_left = [0; N];

    for (pixel, above) in pixels.iter_mut().zip(above_pixels) {
        for i in 0..N {
            left[i] = pixel[i].wrapping_add(predict(left[i], above[i], above_left[i]));
            pixel[i] = left[i];
        }

        above_left = *above;
    }

    row.len() - row.len() % N
}

#[inline(always)]
fn left(left: u8, _: u8, _: u8) -> u8 {
    left
}

#[inline(always)]
fn average(left: u8, above: u8, _: u8) -> u8 {
    ((u16::from(left) + u16::from(above)) / 2) as u8
}

#[inline(always)]
fn paeth(left: u8, above: u8, above_left: u8) -> u8 {
    let [left, above, above_left] = [left, above, above_left].map(i16::from);
    let low = left.min(above);
    let high = left.max(above);
    let threshold = 3 * above_left - left - above;

    let nearest = if threshold >= high {
        low
    } else if threshold <= low {
        high
    } else {
        above_left
    };

    nearest as u8
}
