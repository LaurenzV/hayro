use super::ComponentData;
use super::codestream::{Header, WaveletTransform};
use super::decode::output_rect;
use super::tile::Tile;
use crate::cancel::Cancel;
use crate::error::{ColorError, Result, bail, err};
use crate::math::{F32Vec, Level, MAX_SIMD_WIDTH, Simd, dispatch};

pub(crate) fn apply_inverse(
    components: &mut [ComponentData],
    tile: &Tile<'_>,
    header: &Header,
    cancel: Cancel<'_>,
) -> Result<()> {
    if components.len() < 3 {
        return if header.strict {
            err!(ColorError::Mct)
        } else {
            Ok(())
        };
    }

    let (s, _) = components.split_at_mut(3);
    let [s0, s1, s2] = s else { unreachable!() };

    let component_infos = &tile.component_infos;
    let transform = component_infos[0].wavelet_transform();

    if transform != component_infos[1].wavelet_transform()
        || component_infos[1].wavelet_transform() != component_infos[2].wavelet_transform()
    {
        bail!(ColorError::Mct);
    }

    if s0.container.len() != s1.container.len() || s1.container.len() != s2.container.len() {
        bail!(ColorError::Mct);
    }

    // With mismatched subsampling, which is invalid, the areas can reach into tiles not decoded yet.
    let [r0, r1, r2] = [0, 1, 2].map(|i| output_rect(tile, &component_infos[i], header));
    let rect = r0.intersect(r1).intersect(r2);

    if rect.width() == 0 {
        return Ok(());
    }

    let image_width = header.size_data.image_width() as usize;

    for y in rect.y0..rect.y1 {
        cancel.check()?;

        let row_start = y as usize * image_width;
        let row = row_start + rect.x0 as usize..row_start + rect.x1 as usize;

        apply_inner(
            transform,
            &mut s0.container[row.clone()],
            &mut s1.container[row.clone()],
            &mut s2.container[row],
        );
    }

    Ok(())
}

fn apply_inner(transform: WaveletTransform, s0: &mut [f32], s1: &mut [f32], s2: &mut [f32]) {
    let simd_len = s0.len() - s0.len() % MAX_SIMD_WIDTH;
    let (s0, rest0) = s0.split_at_mut(simd_len);
    let (s1, rest1) = s1.split_at_mut(simd_len);
    let (s2, rest2) = s2.split_at_mut(simd_len);
    let rest = [rest0, rest1, rest2];

    let mut padded = [[0.0; MAX_SIMD_WIDTH]; 3];

    for (padded, rest) in padded.iter_mut().zip(&rest) {
        padded[..rest.len()].copy_from_slice(rest);
    }

    let [p0, p1, p2] = &mut padded;

    dispatch!(Level::new(), simd => {
        apply_inner_impl(simd, transform, s0, s1, s2);
        apply_inner_impl(simd, transform, p0, p1, p2);
    });

    for (rest, padded) in rest.into_iter().zip(&padded) {
        rest.copy_from_slice(&padded[..rest.len()]);
    }
}

#[inline(always)]
fn apply_inner_impl<S: Simd>(
    simd: S,
    transform: WaveletTransform,
    s0: &mut [f32],
    s1: &mut [f32],
    s2: &mut [f32],
) {
    let lanes = S::LANES;

    for ((s0, s1), s2) in s0
        .chunks_exact_mut(lanes)
        .zip(s1.chunks_exact_mut(lanes))
        .zip(s2.chunks_exact_mut(lanes))
    {
        let y0 = F32Vec::from_slice(simd, s0);
        let y1 = F32Vec::from_slice(simd, s1);
        let y2 = F32Vec::from_slice(simd, s2);

        let (i0, i1, i2) = match transform {
            WaveletTransform::Irreversible97 => (
                y2.mul_add(F32Vec::splat(simd, 1.402), y0),
                y2.mul_add(
                    F32Vec::splat(simd, -0.71414),
                    y1.mul_add(F32Vec::splat(simd, -0.34413), y0),
                ),
                y1.mul_add(F32Vec::splat(simd, 1.772), y0),
            ),
            WaveletTransform::Reversible53 => {
                let i1 = y0 - ((y2 + y1) * 0.25).floor();

                (y2 + i1, i1, y1 + i1)
            }
        };

        i0.store(s0);
        i1.store(s1);
        i2.store(s2);
    }
}
