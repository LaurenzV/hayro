use super::ComponentData;
use super::codestream::{ComponentInfo, Header, WaveletTransform};
use super::rect::IntRect;
use super::tile::{ComponentTile, ResolutionTile, Tile};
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

    let rect = output_rect(tile, &component_infos[0], header);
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
    match transform {
        WaveletTransform::Irreversible97 => {
            for ((y0, y1), y2) in s0
                .chunks_exact_mut(lanes)
                .zip(s1.chunks_exact_mut(lanes))
                .zip(s2.chunks_exact_mut(lanes))
            {
                let y_0 = F32Vec::from_slice(simd, y0);
                let y_1 = F32Vec::from_slice(simd, y1);
                let y_2 = F32Vec::from_slice(simd, y2);

                let i0 = y_2.mul_add(F32Vec::splat(simd, 1.402), y_0);
                let i1 = y_2.mul_add(
                    F32Vec::splat(simd, -0.71414),
                    y_1.mul_add(F32Vec::splat(simd, -0.34413), y_0),
                );
                let i2 = y_1.mul_add(F32Vec::splat(simd, 1.772), y_0);

                i0.store(y0);
                i1.store(y1);
                i2.store(y2);
            }
        }
        WaveletTransform::Reversible53 => {
            for ((y0, y1), y2) in s0
                .chunks_exact_mut(lanes)
                .zip(s1.chunks_exact_mut(lanes))
                .zip(s2.chunks_exact_mut(lanes))
            {
                let y_0 = F32Vec::from_slice(simd, y0);
                let y_1 = F32Vec::from_slice(simd, y1);
                let y_2 = F32Vec::from_slice(simd, y2);

                let i1 = y_0 - ((y_2 + y_1) * 0.25).floor();
                let i0 = y_2 + i1;
                let i2 = y_1 + i1;

                i0.store(y0);
                i1.store(y1);
                i2.store(y2);
            }
        }
    }
}

fn output_rect(tile: &Tile<'_>, component_info: &ComponentInfo, header: &Header) -> IntRect {
    let size_data = &header.size_data;
    let size_info = &component_info.size_info;

    let rect = ResolutionTile::new(
        ComponentTile::new(tile, component_info),
        component_info.num_resolution_levels() - 1 - header.skipped_resolution_levels,
    )
    .rect;

    let scale_x = u32::from(size_info.horizontal_resolution) / size_data.x_shrink_factor;
    let scale_y = u32::from(size_info.vertical_resolution) / size_data.y_shrink_factor;

    let output_x = |x: u32| {
        x.saturating_mul(scale_x)
            .saturating_sub(size_data.image_x_offset())
            .min(size_data.image_width())
    };
    let output_y = |y: u32| {
        y.saturating_mul(scale_y)
            .saturating_sub(size_data.image_y_offset())
            .min(size_data.image_height())
    };

    // The first sample of a subsampled component also covers the image area before it.
    let x0 = if tile.rect.x0 == size_data.image_area_x_offset {
        0
    } else {
        output_x(rect.x0)
    };
    let y0 = if tile.rect.y0 == size_data.image_area_y_offset {
        0
    } else {
        output_y(rect.y0)
    };

    IntRect::from_ltrb(x0, y0, output_x(rect.x1), output_y(rect.y1))
}
