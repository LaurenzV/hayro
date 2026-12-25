use alloc::boxed::Box;
use alloc::vec::Vec;

use super::bitplane::{BitPlaneDecodeBuffers, BitPlaneDecodeContext};
use super::build::{
    CodeBlock, Decomposition, Layer, PlanePosition, Precinct, Segment, SubBand, SubBandType,
};
use super::codestream::{ComponentInfo, Header, QuantizationStyle, WaveletTransform};
use super::progression::{ProgressionData, progression_iterator};
use super::rect::IntRect;
use super::tag_tree::TagNode;
use super::tile::{ComponentTile, ResolutionTile, Tile};
use super::{ComponentData, bitplane, build, idwt, mct, segment, tile};
use crate::cancel::Cancel;
use crate::error::{DecodingError, Result, TileError, ValidationError, bail};
use crate::j2c::segment::MAX_BITPLANE_COUNT;
use crate::math::{Level, SimdBuffer, dispatch};
use crate::reader::BitReader;
use core::ops::Range;

/// A decoder context for decoding JPEG2000 images.
#[derive(Default)]
pub struct DecoderContext<'a> {
    tile_decode_context: TileDecodeContext,
    pub(crate) channel_data: Vec<ComponentData>,
    storage: DecompositionStorage<'a>,
}

impl DecoderContext<'_> {
    fn reset(
        &mut self,
        header: &Header,
        initial_tile: &Tile<'_>,
        cancel: Cancel<'_>,
    ) -> Result<()> {
        self.storage.reset();

        self.channel_data.clear();
        let sample_count = (header.size_data.image_width() as usize)
            .checked_mul(header.size_data.image_height() as usize)
            .ok_or(ValidationError::ImageTooLarge)?;
        // TODO: SIMD Buffers should be reused across runs!
        for info in &initial_tile.component_infos {
            cancel.check()?;

            self.channel_data.push(ComponentData {
                container: SimdBuffer::zeros(sample_count),
                bit_depth: info.size_info.precision,
                is_signed: info.size_info.is_signed,
            });
        }

        Ok(())
    }
}

pub(crate) fn decode<'a>(
    data: &'a [u8],
    header: &'a Header,
    ctx: &mut DecoderContext<'a>,
    cancel: Cancel<'_>,
) -> Result<()> {
    let mut reader = BitReader::new(data);
    let tiles = tile::parse(&mut reader, header)?;

    if tiles.is_empty() {
        bail!(TileError::Invalid);
    }

    ctx.reset(header, &tiles[0], cancel)?;

    for tile in &tiles {
        cancel.check()?;

        let progression_iterator = progression_iterator(tile, header)?;

        decode_tile(
            tile,
            header,
            progression_iterator,
            &mut ctx.tile_decode_context,
            &mut ctx.channel_data,
            &mut ctx.storage,
            cancel,
        )?;

        if tile.mct {
            mct::apply_inverse(&mut ctx.channel_data, tile, header, cancel)?;
        }
    }

    apply_level_shift(&mut ctx.channel_data, cancel)?;

    Ok(())
}

#[derive(Clone)]
pub(crate) struct TileDecompositions {
    pub(crate) first_ll_sub_band: usize,
    pub(crate) decompositions: Range<usize>,
}

impl TileDecompositions {
    pub(crate) fn sub_band_iter(
        &self,
        resolution: u8,
        decompositions: &[Decomposition],
    ) -> SubBandIter {
        let indices = if resolution == 0 {
            [
                self.first_ll_sub_band,
                self.first_ll_sub_band,
                self.first_ll_sub_band,
            ]
        } else {
            decompositions[self.decompositions.clone()][resolution as usize - 1].sub_bands
        };

        SubBandIter {
            next_idx: 0,
            indices,
            resolution,
        }
    }
}

#[derive(Clone)]
pub(crate) struct SubBandIter {
    resolution: u8,
    next_idx: usize,
    indices: [usize; 3],
}

impl Iterator for SubBandIter {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        let value = if self.resolution == 0 {
            if self.next_idx > 0 {
                None
            } else {
                Some(self.indices[0])
            }
        } else if self.next_idx >= self.indices.len() {
            None
        } else {
            Some(self.indices[self.next_idx])
        };

        self.next_idx += 1;

        value
    }
}

#[derive(Default)]
pub(crate) struct DecompositionStorage<'a> {
    pub(crate) segments: Vec<Segment<'a>>,
    pub(crate) layers: Vec<Layer>,
    pub(crate) code_blocks: Vec<CodeBlock>,
    pub(crate) precincts: Vec<Precinct>,
    pub(crate) tag_tree_nodes: Vec<TagNode>,
    pub(crate) sub_bands: Vec<SubBand>,
    pub(crate) decompositions: Vec<Decomposition>,
    pub(crate) tile_decompositions: Vec<TileDecompositions>,
}

impl DecompositionStorage<'_> {
    fn reset(&mut self) {
        self.segments.clear();
        self.layers.clear();
        self.code_blocks.clear();
        self.precincts.clear();
        self.sub_bands.clear();
        self.decompositions.clear();
        self.tile_decompositions.clear();
        self.tag_tree_nodes.clear();
    }
}

#[derive(Default)]
pub(crate) struct TileDecodeContext {
    pub(crate) idwt_row_buffer: Vec<f32>,
    // For tile-components that can't be decoded directly into the image.
    pub(crate) samples: Vec<f32>,
    pub(crate) bit_plane_decode_context: BitPlaneDecodeContext,
    pub(crate) bit_plane_decode_buffers: BitPlaneDecodeBuffers,
}

pub(crate) fn output_rect(
    tile: &Tile<'_>,
    component_info: &ComponentInfo,
    header: &Header,
) -> IntRect {
    let size_data = &header.size_data;
    let (scale_x, scale_y) = size_data.output_scale(&component_info.size_info);

    let rect = ResolutionTile::new(
        ComponentTile::new(tile, component_info),
        component_info.num_resolution_levels() - 1 - header.skipped_resolution_levels,
    )
    .rect;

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

pub(crate) struct Plane<'a> {
    pub(crate) samples: &'a mut [f32],
    pub(crate) stride: usize,
}

impl Plane<'_> {
    pub(crate) fn at(&mut self, position: PlanePosition) -> (&mut [f32], usize) {
        (
            &mut self.samples[position.y * self.stride + position.x..],
            position.row_step.saturating_mul(self.stride),
        )
    }
}

fn decode_tile<'a, 'b>(
    tile: &'b Tile<'a>,
    header: &Header,
    progression_iterator: Box<dyn Iterator<Item = ProgressionData> + '_>,
    tile_ctx: &mut TileDecodeContext,
    channel_data: &mut [ComponentData],
    storage: &mut DecompositionStorage<'a>,
    cancel: Cancel<'_>,
) -> Result<()> {
    storage.reset();

    build::build(tile, storage, header.skipped_resolution_levels, cancel)?;
    segment::parse(tile, progression_iterator, header, storage, cancel)?;

    for (idx, component_info) in tile.component_infos.iter().enumerate() {
        cancel.check()?;

        let resolution_levels =
            component_info.num_resolution_levels() - header.skipped_resolution_levels;
        let rect = ResolutionTile::new(
            ComponentTile::new(tile, component_info),
            resolution_levels - 1,
        )
        .rect;

        if rect.width() == 0 || rect.height() == 0 {
            continue;
        }

        let output = output_rect(tile, component_info, header);
        let image = &mut channel_data[idx].container;
        let image_width = header.size_data.image_width() as usize;
        let is_direct = header.size_data.output_scale(&component_info.size_info) == (1, 1)
            && (output.width(), output.height()) == (rect.width(), rect.height());

        let mut buffer = core::mem::take(&mut tile_ctx.samples);
        let mut plane = if is_direct {
            Plane {
                samples: &mut image[output.y0 as usize * image_width + output.x0 as usize..],
                stride: image_width,
            }
        } else {
            let len = usize::try_from(rect.area()).map_err(|_| ValidationError::ImageTooLarge)?;
            buffer.clear();
            cancel.resize(&mut buffer, len)?;

            Plane {
                samples: &mut buffer,
                stride: rect.width() as usize,
            }
        };

        decode_component_tile_bit_planes(idx, tile, tile_ctx, storage, &mut plane, header, cancel)?;
        idwt::apply(
            storage,
            &mut tile_ctx.idwt_row_buffer,
            idx,
            resolution_levels,
            &mut plane,
            component_info.wavelet_transform(),
            cancel,
        )?;

        if !is_direct {
            store(&buffer, rect, output, header, image, component_info, cancel)?;
        }

        tile_ctx.samples = buffer;
    }

    Ok(())
}

fn decode_component_tile_bit_planes<'a>(
    component_idx: usize,
    tile: &Tile<'a>,
    tile_ctx: &mut TileDecodeContext,
    storage: &DecompositionStorage<'a>,
    plane: &mut Plane<'_>,
    header: &Header,
    cancel: Cancel<'_>,
) -> Result<()> {
    let component_info = &tile.component_infos[component_idx];

    for resolution in 0..component_info.num_resolution_levels() - header.skipped_resolution_levels {
        let tile_composition = &storage.tile_decompositions[component_idx];
        let sub_band_iter = tile_composition.sub_band_iter(resolution, &storage.decompositions);

        for sub_band_idx in sub_band_iter {
            decode_sub_band_bitplanes(
                sub_band_idx,
                resolution,
                component_info,
                tile_ctx,
                storage,
                plane,
                header,
                cancel,
            )?;
        }
    }

    Ok(())
}

fn decode_sub_band_bitplanes(
    sub_band_idx: usize,
    resolution: u8,
    component_info: &ComponentInfo,
    tile_ctx: &mut TileDecodeContext,
    storage: &DecompositionStorage<'_>,
    plane: &mut Plane<'_>,
    header: &Header,
    cancel: Cancel<'_>,
) -> Result<()> {
    let sub_band = &storage.sub_bands[sub_band_idx];

    let quantised =
        component_info.quantization_info.quantization_style != QuantizationStyle::NoQuantization;
    let irreversible = component_info.wavelet_transform() == WaveletTransform::Irreversible97;
    let dequantization_step = {
        if !quantised {
            1.0
        } else {
            let (exponent, mantissa) =
                component_info.exponent_mantissa(sub_band.sub_band_type, resolution)?;

            let r_b = {
                let log_gain = match sub_band.sub_band_type {
                    SubBandType::LowLow => 0,
                    SubBandType::LowHigh => 1,
                    SubBandType::HighLow => 1,
                    SubBandType::HighHigh => 2,
                };

                component_info.size_info.precision as u16 + log_gain
            };

            crate::math::pow2i(r_b as i32 - exponent as i32) * (1.0 + (mantissa as f32) / 2048.0)
        }
    };

    let num_bitplanes = {
        let (exponent, _) = component_info.exponent_mantissa(sub_band.sub_band_type, resolution)?;
        let num_bitplanes = (component_info.quantization_info.guard_bits as u16)
            .checked_add(exponent)
            .and_then(|x| x.checked_sub(1))
            .and_then(|x| x.checked_add(component_info.roi_shift as u16))
            .ok_or(DecodingError::InvalidBitplaneCount)?;

        if num_bitplanes > MAX_BITPLANE_COUNT as u16 {
            bail!(DecodingError::TooManyBitplanes);
        }

        num_bitplanes as u8
    };

    let level = Level::new();

    for precinct in sub_band
        .precincts
        .clone()
        .map(|idx| &storage.precincts[idx])
    {
        for code_block in precinct
            .code_blocks
            .clone()
            .map(|idx| &storage.code_blocks[idx])
        {
            cancel.check()?;

            // The plane starts out zeroed, which is what an empty code block decodes to.
            if code_block.number_of_coding_passes == 0 {
                continue;
            }

            bitplane::decode(
                code_block,
                sub_band.sub_band_type,
                num_bitplanes,
                &component_info.coding_style.parameters.code_block_style,
                tile_ctx,
                storage,
                header.strict,
            )?;

            let position = sub_band.position;
            let (output, output_stride) = plane.at(PlanePosition {
                x: position.x + (code_block.rect.x0 - sub_band.rect.x0) as usize,
                y: position.y
                    + (code_block.rect.y0 - sub_band.rect.y0) as usize * position.row_step,
                ..position
            });

            dispatch!(level, simd => tile_ctx.bit_plane_decode_context.reconstruct(
                simd,
                output,
                output_stride,
                irreversible,
                component_info.roi_shift,
                dequantization_step,
            ));
        }
    }

    Ok(())
}

fn apply_level_shift(channel_data: &mut [ComponentData], cancel: Cancel<'_>) -> Result<()> {
    for channel in channel_data.iter_mut() {
        cancel.check()?;
        channel.level_shift_and_clamp();
    }

    Ok(())
}

fn store(
    samples: &[f32],
    rect: IntRect,
    output: IntRect,
    header: &Header,
    image: &mut [f32],
    component_info: &ComponentInfo,
    cancel: Cancel<'_>,
) -> Result<()> {
    let size_data = &header.size_data;
    let (scale_x, scale_y) = size_data.output_scale(&component_info.size_info);
    let width = rect.width() as usize;
    let image_width = size_data.image_width() as usize;
    let image_x_offset = size_data.image_x_offset();
    let image_y_offset = size_data.image_y_offset();

    for y in output.y0..output.y1 {
        cancel.check()?;

        let input_y = ((y + image_y_offset) / scale_y).max(rect.y0) - rect.y0;
        let input_row = &samples[input_y as usize * width..][..width];
        let output_row = &mut image[y as usize * image_width..][..image_width]
            [output.x0 as usize..output.x1 as usize];

        for (x, sample) in (output.x0..output.x1).zip(output_row) {
            let input_x = ((x + image_x_offset) / scale_x).max(rect.x0) - rect.x0;
            *sample = input_row[input_x as usize];
        }
    }

    Ok(())
}
