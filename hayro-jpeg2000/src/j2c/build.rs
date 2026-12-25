use super::decode::{DecompositionStorage, TileDecompositions};
use super::rect::IntRect;
use super::tag_tree::TagTree;
use super::tile::{ResolutionTile, Tile};
use crate::cancel::Cancel;
use crate::error::{DecodingError, Result, ValidationError};
use core::iter;
use core::ops::Range;

pub(crate) fn build(
    tile: &Tile<'_>,
    storage: &mut DecompositionStorage<'_>,
    skipped_resolution_levels: u8,
    cancel: Cancel<'_>,
) -> Result<()> {
    build_decompositions(tile, storage, skipped_resolution_levels, cancel)
}

pub(crate) struct Decomposition {
    // In the order high-low, low-high and high-high.
    pub(crate) sub_bands: [usize; 3],
    pub(crate) rect: IntRect,
    pub(crate) position: PlanePosition,
}

// Coefficients start out in the rows they get interleaved to, so that the transform works in place.
#[derive(Clone, Copy, Default)]
pub(crate) struct PlanePosition {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) row_step: usize,
}

#[derive(Clone)]
pub(crate) struct SubBand {
    pub(crate) sub_band_type: SubBandType,
    pub(crate) rect: IntRect,
    pub(crate) precincts: Range<usize>,
    pub(crate) position: PlanePosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubBandType {
    LowLow = 0,
    HighLow = 1,
    LowHigh = 2,
    HighHigh = 3,
}

#[derive(Clone)]
pub(crate) struct Precinct {
    pub(crate) code_blocks: Range<usize>,
    pub(crate) code_inclusion_tree: TagTree,
    pub(crate) zero_bitplane_tree: TagTree,
}

pub(crate) struct PrecinctData {
    pub(crate) r_x: u32,
    pub(crate) r_y: u32,
    pub(crate) rect: IntRect,
    pub(crate) idx: u64,
}

#[derive(Clone)]
pub(crate) struct CodeBlock {
    pub(crate) rect: IntRect,
    pub(crate) x_idx: u32,
    pub(crate) y_idx: u32,
    pub(crate) layers: Range<usize>,
    pub(crate) has_been_included: bool,
    pub(crate) missing_bit_planes: u8,
    pub(crate) number_of_coding_passes: u8,
    pub(crate) l_block: u32,
}

pub(crate) struct Segment<'a> {
    pub(crate) idx: u8,
    pub(crate) coding_pases: u8,
    pub(crate) data_length: u32,
    pub(crate) data: &'a [u8],
}

#[derive(Clone)]
pub(crate) struct Layer {
    pub(crate) segments: Option<Range<usize>>,
}

fn block_indices(start: u32, end: u32, size: u32) -> Range<u32> {
    if start == end {
        0..0
    } else {
        start / size..end.div_ceil(size)
    }
}

fn build_decompositions(
    tile: &Tile<'_>,
    storage: &mut DecompositionStorage<'_>,
    skipped_resolution_levels: u8,
    cancel: Cancel<'_>,
) -> Result<()> {
    for component_tile in tile.component_tiles() {
        // Tile-part headers can lower the resolution levels below the skipped count.
        let decoded_resolutions = component_tile
            .component_info
            .num_resolution_levels()
            .checked_sub(skipped_resolution_levels)
            .filter(|r| *r > 0)
            .ok_or(ValidationError::InvalidComponentMetadata)?;
        let d_start = storage.decompositions.len();
        let mut resolution_tiles = component_tile.resolution_tiles();

        let build_sub_band = |sub_band_type: SubBandType,
                              resolution_tile: &ResolutionTile<'_>,
                              storage: &mut DecompositionStorage<'_>|
         -> Result<usize> {
            let sub_band_rect = resolution_tile.sub_band_rect(sub_band_type);

            let precincts = build_precincts(resolution_tile, sub_band_rect, tile, storage, cancel)?;

            let idx = storage.sub_bands.len();
            storage.sub_bands.push(SubBand {
                sub_band_type,
                rect: sub_band_rect,
                precincts: precincts.clone(),
                position: PlanePosition::default(),
            });

            Ok(idx)
        };

        let ll_resolution_tile = resolution_tiles.next().unwrap();
        let first_ll_sub_band = build_sub_band(SubBandType::LowLow, &ll_resolution_tile, storage)?;

        for resolution_tile in resolution_tiles {
            let decomposition = Decomposition {
                sub_bands: [
                    build_sub_band(SubBandType::HighLow, &resolution_tile, storage)?,
                    build_sub_band(SubBandType::LowHigh, &resolution_tile, storage)?,
                    build_sub_band(SubBandType::HighHigh, &resolution_tile, storage)?,
                ],
                rect: resolution_tile.rect,
                position: PlanePosition::default(),
            };

            storage.decompositions.push(decomposition);
        }

        let d_end = storage.decompositions.len();

        storage.tile_decompositions.push(TileDecompositions {
            decompositions: d_start..d_end,
            first_ll_sub_band,
        });

        let decoded = d_start..d_start + usize::from(decoded_resolutions) - 1;
        storage.sub_bands[first_ll_sub_band].position =
            position_sub_bands(&mut storage.decompositions[decoded], &mut storage.sub_bands);
    }

    Ok(())
}

fn position_sub_bands(
    decompositions: &mut [Decomposition],
    sub_bands: &mut [SubBand],
) -> PlanePosition {
    let mut position = PlanePosition {
        x: 0,
        y: 0,
        row_step: 1,
    };

    for decomposition in decompositions.iter_mut().rev() {
        decomposition.position = position;

        let rect = decomposition.rect;
        let high_x = (rect.x1.div_ceil(2) - rect.x0.div_ceil(2)) as usize;
        let second_y = position.y.saturating_add(position.row_step);

        let (low_y, high_y) = if rect.y0.is_multiple_of(2) {
            (position.y, second_y)
        } else {
            (second_y, position.y)
        };

        let row_step = position.row_step.saturating_mul(2);

        let [hl, lh, hh] = decomposition.sub_bands;

        for (sub_band, x, y) in [(hl, high_x, low_y), (lh, 0, high_y), (hh, high_x, high_y)] {
            sub_bands[sub_band].position = PlanePosition { x, y, row_step };
        }

        position = PlanePosition {
            x: 0,
            y: low_y,
            row_step,
        };
    }

    position
}

fn build_precincts(
    resolution_tile: &ResolutionTile<'_>,
    sub_band_rect: IntRect,
    tile: &Tile<'_>,
    storage: &mut DecompositionStorage<'_>,
    cancel: Cancel<'_>,
) -> Result<Range<usize>> {
    let start = storage.precincts.len();

    for precinct_data in resolution_tile
        .precincts()
        .ok_or(DecodingError::InvalidPrecinct)?
    {
        cancel.check()?;

        let rect = precinct_data.rect.intersect(sub_band_rect);
        let columns = block_indices(rect.x0, rect.x1, resolution_tile.code_block_width());
        let rows = block_indices(rect.y0, rect.y1, resolution_tile.code_block_height());
        let code_blocks_x = columns.end - columns.start;
        let code_blocks_y = rows.end - rows.start;

        let blocks = build_code_blocks(
            columns,
            rows,
            sub_band_rect,
            resolution_tile,
            tile,
            storage,
            cancel,
        )?;

        let code_inclusion_tree =
            TagTree::new(code_blocks_x, code_blocks_y, &mut storage.tag_tree_nodes);
        let zero_bitplane_tree =
            TagTree::new(code_blocks_x, code_blocks_y, &mut storage.tag_tree_nodes);

        storage.precincts.push(Precinct {
            code_blocks: blocks,
            code_inclusion_tree,
            zero_bitplane_tree,
        });
    }

    let end = storage.precincts.len();

    Ok(start..end)
}

fn build_code_blocks(
    columns: Range<u32>,
    rows: Range<u32>,
    sub_band_rect: IntRect,
    tile_instance: &ResolutionTile<'_>,
    tile: &Tile<'_>,
    storage: &mut DecompositionStorage<'_>,
    cancel: Cancel<'_>,
) -> Result<Range<usize>> {
    let code_block_width = tile_instance.code_block_width();
    let code_block_height = tile_instance.code_block_height();

    let start = storage.code_blocks.len();

    for row in rows.clone() {
        cancel.check()?;

        let y = row * code_block_height;

        for column in columns.clone() {
            let x = column * code_block_width;
            let area = IntRect::from_xywh(x, y, code_block_width, code_block_height)
                .intersect(sub_band_rect);

            let start = storage.layers.len();
            storage.layers.extend(iter::repeat_n(
                Layer { segments: None },
                tile.num_layers as usize,
            ));
            let end = storage.layers.len();

            storage.code_blocks.push(CodeBlock {
                x_idx: column - columns.start,
                y_idx: row - rows.start,
                rect: area,
                has_been_included: false,
                missing_bit_planes: 0,
                l_block: 3,
                number_of_coding_passes: 0,
                layers: start..end,
            });
        }
    }

    let end = storage.code_blocks.len();

    Ok(start..end)
}
