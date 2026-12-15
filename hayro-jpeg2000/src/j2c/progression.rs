use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::codestream::{Header, ProgressionOrder};
use super::tile::{ComponentTile, ResolutionTile, Tile};
use crate::cancel::Cancel;
use crate::error::{DecodingError, Result};
use core::iter;
use core::ops::Range;

#[derive(Default, Copy, Clone, Debug, PartialEq, Hash, Eq, PartialOrd, Ord)]
pub(crate) struct ProgressionData {
    pub(crate) layer_num: u8,
    pub(crate) resolution: u8,
    pub(crate) component: u16,
    pub(crate) precinct: u64,
}

pub(crate) fn progression_iterator<'a>(
    tile: &'a Tile<'a>,
    header: &'a Header,
    cancel: Cancel<'a>,
) -> Result<Box<dyn Iterator<Item = Result<ProgressionData>> + 'a>> {
    let progression_changes = if tile.progression_changes.is_empty() {
        &header.progression_changes
    } else {
        &tile.progression_changes
    };
    let resolutions = resolution_count(tile);
    if progression_changes.is_empty() {
        let mut next = progression_order(
            tile,
            tile.progression_order,
            tile.num_layers,
            0..resolutions,
            &[],
        )?;
        return Ok(Box::new(iter::from_fn(move || next(&[]).map(Ok))));
    }

    let components = tile.component_infos.len() as u16;
    let mut coverage = vec![Vec::new(); usize::from(resolutions)];
    let mut active = vec![Vec::new(); usize::from(resolutions)];
    let mut changes = progression_changes.iter();
    let mut current = None;
    let mut next_packet = move || -> Result<Option<ProgressionData>> {
        loop {
            let next = match &mut current {
                Some(next) => next,
                None => {
                    let Some(change) = changes.next() else {
                        return Ok(None);
                    };
                    cancel.check()?;
                    let layers = change.layer_end.min(u16::from(tile.num_layers)) as u8;
                    let levels = change.resolution_start..change.resolution_end.min(resolutions);
                    let mut empty = true;
                    for resolution in levels.clone() {
                        let tree = &mut coverage[usize::from(resolution)];
                        if tree.is_empty() {
                            tree.resize(2 * usize::from(components) - 1, 0);
                        }
                        let row = &mut active[usize::from(resolution)];
                        row.clear();
                        claim_components(
                            tree,
                            0..components,
                            change.component_start..change.component_end,
                            layers,
                            row,
                        );
                        empty &= row.is_empty();
                    }
                    if empty {
                        continue;
                    }
                    current.insert(progression_order(
                        tile,
                        change.progression_order,
                        layers,
                        levels,
                        &active,
                    )?)
                }
            };
            if let Some(packet) = next(&active) {
                return Ok(Some(packet));
            }
            current = None;
        }
    };
    Ok(Box::new(iter::from_fn(move || next_packet().transpose())))
}

type ActiveComponents = Vec<(u16, u8)>;

fn resolution_count(tile: &Tile<'_>) -> u8 {
    tile.component_infos
        .iter()
        .map(|c| c.num_resolution_levels())
        .max()
        .unwrap_or(0)
}

fn component_at(
    tile: &Tile<'_>,
    active: &[ActiveComponents],
    resolution: u8,
    index: usize,
) -> Option<(u16, u8)> {
    if active.is_empty() {
        (index < tile.component_infos.len()).then_some((index as u16, 0))
    } else {
        active[usize::from(resolution)].get(index).copied()
    }
}

fn claim_components(
    tree: &mut [u8],
    range: Range<u16>,
    requested: Range<u16>,
    layers: u8,
    active: &mut ActiveComponents,
) {
    if tree[0] >= layers || range.end <= requested.start || range.start >= requested.end {
        return;
    }
    if range.len() == 1 {
        active.push((range.start, tree[0]));
        tree[0] = layers;
        return;
    }

    let mid = range.start.midpoint(range.end);
    let (left, right) = tree[1..].split_at_mut(2 * usize::from(mid - range.start) - 1);
    claim_components(left, range.start..mid, requested.clone(), layers, active);
    claim_components(right, mid..range.end, requested, layers, active);
    tree[0] = left[0].min(right[0]);
}

fn progression_order<'a>(
    tile: &'a Tile<'a>,
    order: ProgressionOrder,
    layers: u8,
    resolutions: Range<u8>,
    active: &[ActiveComponents],
) -> Result<impl FnMut(&[ActiveComponents]) -> Option<ProgressionData> + use<'a>> {
    enum Packets<L, P> {
        Layer(L),
        Position(P),
    }
    use ProgressionOrder::*;
    let mut packets = match order {
        LayerResolutionComponentPosition | ResolutionLayerComponentPosition => {
            let layers_first = matches!(order, LayerResolutionComponentPosition);
            let (outer, inner) = if layers_first {
                (0..layers, resolutions)
            } else {
                (resolutions, 0..layers)
            };
            let mut levels = outer.flat_map(move |a| {
                inner
                    .clone()
                    .map(move |b| if layers_first { (a, b) } else { (b, a) })
            });
            let mut level = levels.next();
            let mut index = 0;
            let mut packet = ProgressionData::default();
            let mut precincts = 0..0;
            Packets::Layer(move |active: &[ActiveComponents]| {
                loop {
                    if let Some(precinct) = precincts.next() {
                        return Some(ProgressionData { precinct, ..packet });
                    }
                    let (layer, resolution) = level?;
                    let Some((component, start_layer)) =
                        component_at(tile, active, resolution, index)
                    else {
                        level = levels.next();
                        index = 0;
                        continue;
                    };
                    index += 1;
                    let info = &tile.component_infos[usize::from(component)];
                    if layer < start_layer || resolution >= info.num_resolution_levels() {
                        continue;
                    }
                    packet = ProgressionData {
                        layer_num: layer,
                        resolution,
                        component,
                        precinct: 0,
                    };
                    let component_tile = ComponentTile::new(tile, info);
                    precincts = 0..ResolutionTile::new(component_tile, resolution).num_precincts();
                }
            })
        }
        _ => {
            let mut packets = uncovered_precincts(tile, resolutions, active)
                .ok_or(DecodingError::InvalidProgressionIterator)?;
            match order {
                ResolutionPositionComponentLayer => packets.sort_unstable_by_key(|e| {
                    (e.resolution, e.position, e.component_idx, e.precinct_idx)
                }),
                PositionComponentResolutionLayer => packets.sort_unstable_by_key(|e| {
                    (e.position, e.component_idx, e.resolution, e.precinct_idx)
                }),
                ComponentPositionResolutionLayer => packets.sort_unstable_by_key(|e| {
                    (e.component_idx, e.position, e.resolution, e.precinct_idx)
                }),
                _ => unreachable!(),
            }
            Packets::Position(packets.into_iter().flat_map(move |e| {
                (e.start_layer..layers).map(move |layer| ProgressionData {
                    layer_num: layer,
                    resolution: e.resolution,
                    component: e.component_idx,
                    precinct: e.precinct_idx,
                })
            }))
        }
    };
    Ok(move |active: &[ActiveComponents]| match &mut packets {
        Packets::Layer(next) => next(active),
        Packets::Position(iter) => iter.next(),
    })
}

struct PrecinctStore {
    start_layer: u8,
    resolution: u8,
    position: (u32, u32),
    component_idx: u16,
    precinct_idx: u64,
}

fn uncovered_precincts(
    tile: &Tile<'_>,
    resolutions: Range<u8>,
    active: &[ActiveComponents],
) -> Option<Vec<PrecinctStore>> {
    let mut elements = vec![];

    let mut add = |component_idx, start_layer, resolution_tile: ResolutionTile<'_>| {
        elements.extend(resolution_tile.precincts()?.map(|d| PrecinctStore {
            start_layer,
            position: (d.r_y, d.r_x),
            component_idx,
            resolution: resolution_tile.resolution,
            precinct_idx: d.idx,
        }));
        Some(())
    };

    if active.is_empty() {
        for (index, component) in tile.component_tiles().enumerate() {
            for resolution in component.resolution_tiles() {
                add(index as u16, 0, resolution)?;
            }
        }
    } else {
        for resolution in resolutions {
            for &(index, start_layer) in &active[usize::from(resolution)] {
                let info = &tile.component_infos[usize::from(index)];
                if resolution < info.num_resolution_levels() {
                    let component = ComponentTile::new(tile, info);
                    add(
                        index,
                        start_layer,
                        ResolutionTile::new(component, resolution),
                    )?;
                }
            }
        }
    }
    Some(elements)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::j2c::codestream::ProgressionChange;
    use crate::j2c::{parse_raw, tile};
    use crate::reader::BitReader;
    use ProgressionOrder::*;
    use alloc::collections::BTreeSet;
    use alloc::vec::Vec;

    fn change(
        components: Range<u16>,
        resolutions: Range<u8>,
        layers: u16,
        order: ProgressionOrder,
    ) -> ProgressionChange {
        ProgressionChange {
            component_start: components.start,
            component_end: components.end,
            resolution_start: resolutions.start,
            resolution_end: resolutions.end,
            layer_end: layers,
            progression_order: order,
        }
    }

    fn reference(tile: &Tile<'_>) -> Vec<ProgressionData> {
        let mut seen = BTreeSet::new();
        tile.progression_changes
            .iter()
            .flat_map(|change| {
                let mut next = progression_order(
                    tile,
                    change.progression_order,
                    tile.num_layers,
                    0..resolution_count(tile),
                    &[],
                )
                .unwrap();
                iter::from_fn(move || next(&[])).filter(move |p| {
                    (change.component_start..change.component_end).contains(&p.component)
                        && (change.resolution_start..change.resolution_end).contains(&p.resolution)
                        && u16::from(p.layer_num) < change.layer_end
                })
            })
            .filter(|packet| seen.insert(*packet))
            .collect()
    }

    const MULTI_PRECINCT_CODESTREAM: &[u8] = &[
        0xff, 0x4f, 0xff, 0x51, 0x00, 0x2f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00,
        0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00,
        0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x07, 0x01, 0x01,
        0x07, 0x01, 0x01, 0x07, 0x01, 0x01, 0xff, 0x52, 0x00, 0x0f, 0x01, 0x00, 0x00, 0x03, 0x00,
        0x02, 0x04, 0x04, 0x00, 0x01, 0x44, 0x54, 0x55, 0xff, 0x5c, 0x00, 0x0a, 0x40, 0x40, 0x48,
        0x48, 0x50, 0x48, 0x48, 0x50, 0xff, 0x90, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0e,
        0x00, 0x01, 0xff, 0x93, 0xff, 0xd9,
    ];

    #[test]
    fn covered_cells_do_not_enter_the_positional_sort() {
        let stream =
            parse_raw(MULTI_PRECINCT_CODESTREAM, &crate::DecodeSettings::default()).unwrap();
        let tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let mut active = [vec![], vec![], vec![]];
        let mut tree = [0; 5];
        claim_components(&mut tree, 0..3, 0..2, 3, &mut active[0]);
        claim_components(&mut tree, 0..3, 2..3, 1, &mut active[0]);
        active[0].clear();
        claim_components(&mut tree, 0..3, 0..3, 3, &mut active[0]);
        let cells = uncovered_precincts(&tiles[0], 0..3, &active).unwrap();
        assert!(!cells.is_empty());
        for cell in cells {
            assert_eq!(
                (cell.component_idx, cell.resolution, cell.start_layer),
                (2, 0, 1)
            );
        }
    }

    #[test]
    fn repeated_component_ranges() {
        use crate::{DecodeSettings, DecoderContext, Image};
        const COMPONENTS: u16 = 20_000;
        const MID: u16 = COMPONENTS / 2;
        const CHANGES: u16 = 7_000;
        let mut data = vec![0xff, 0x4f, 0xff, 0x51];
        data.extend((38 + 3 * COMPONENTS).to_be_bytes());
        data.extend([0, 0]);
        for value in [1_u32, 1, 0, 0, 1, 1, 0, 0] {
            data.extend(value.to_be_bytes());
        }
        data.extend(COMPONENTS.to_be_bytes());
        for _ in 0..COMPONENTS {
            data.extend([7, 1, 1]);
        }
        data.extend([0xff, 0x52, 0, 12, 0, 0, 0, 1, 0, 0, 4, 4, 0, 1]);
        data.extend([0xff, 0x5c, 0, 4, 0x40, 0x40]);
        data.extend([0xff, 0x5f]);
        data.extend((2 + 9 * CHANGES).to_be_bytes());
        let upper = iter::repeat_n(MID..COMPONENTS, usize::from(CHANGES - 1));
        for range in upper.chain(iter::once(0..MID)) {
            data.push(0);
            data.extend(range.start.to_be_bytes());
            data.extend([0, 1, 1]);
            data.extend(range.end.to_be_bytes());
            data.push(0);
        }
        data.extend([0xff, 0x90, 0, 10, 0, 0]);
        data.extend((15 + u32::from(COMPONENTS)).to_be_bytes());
        data.extend([0, 1, 0xff, 0x93]);
        data.resize(data.len() + usize::from(COMPONENTS) + 1, 0);
        data.extend([0xff, 0xd9]);

        let image = Image::from_codestream(&data, 1, &DecodeSettings::default()).unwrap();
        let mut ctx = DecoderContext::default();
        let decoded = image.decode(&mut ctx).unwrap();
        assert_eq!(decoded.components().len(), usize::from(COMPONENTS));
        assert!(decoded.components().iter().all(|c| c.samples() == [128.0]));
        let tiles = tile::parse(&mut BitReader::new(image.codestream), &image.header).unwrap();
        let mut packets = progression_iterator(&tiles[0], &image.header, Cancel(None)).unwrap();
        for component in (MID..COMPONENTS).chain(0..MID) {
            assert_eq!(
                packets.next(),
                Some(Ok(ProgressionData {
                    component,
                    ..Default::default()
                }))
            );
        }
        assert_eq!(packets.next(), None);
    }

    #[test]
    fn repeated_changes_and_cancellation() {
        use crate::CancelHandle;
        use alloc::sync::Arc;
        use core::sync::atomic::{AtomicBool, Ordering};
        let stream =
            parse_raw(MULTI_PRECINCT_CODESTREAM, &crate::DecodeSettings::default()).unwrap();
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let tile = &mut tiles[0];
        let first = change(0..1, 0..1, 1, ResolutionPositionComponentLayer);
        tile.progression_changes = vec![first; 8];
        let baseline = reference(tile);
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let handle = CancelHandle::new(move || flag.load(Ordering::Relaxed));
        let mut packets =
            progression_iterator(tile, &stream.header, Cancel(Some(&handle))).unwrap();
        for packet in &baseline {
            assert_eq!(packets.next(), Some(Ok(*packet)));
        }
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(
            packets.next(),
            Some(Err(crate::error::DecodeError::Cancelled))
        );
        assert_eq!(
            progression_iterator(tile, &stream.header, Cancel(None))
                .unwrap()
                .collect::<Result<Vec<_>>>()
                .unwrap(),
            baseline
        );
    }

    #[test]
    fn overlapping_changes_match_first_occurrence() {
        let stream =
            parse_raw(MULTI_PRECINCT_CODESTREAM, &crate::DecodeSettings::default()).unwrap();
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let tile = &mut tiles[0];
        let orders = [
            LayerResolutionComponentPosition,
            ResolutionLayerComponentPosition,
            ResolutionPositionComponentLayer,
            PositionComponentResolutionLayer,
            ComponentPositionResolutionLayer,
        ];
        for first in orders {
            for second in orders {
                tile.progression_changes = vec![
                    change(0..2, 0..2, 2, first),
                    change(1..3, 1..3, 1, second),
                    change(0..2, 0..2, 3, second),
                ];
                let actual = progression_iterator(tile, &stream.header, Cancel(None))
                    .unwrap()
                    .collect::<Result<Vec<_>>>()
                    .unwrap();
                assert_eq!(actual.len(), 104);
                assert_eq!(actual, reference(tile), "{first:?} then {second:?}");
            }
        }
    }
}
