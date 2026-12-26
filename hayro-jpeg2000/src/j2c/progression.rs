use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::codestream::{ProgressionChange, ProgressionOrder};
use super::tile::{ComponentTile, ResolutionTile, Tile};
use crate::cancel::Cancel;
use crate::error::{DecodingError, Result};
use core::cmp::Ordering;
use core::iter;
use core::ops::Range;

#[derive(Default, Copy, Clone, Debug, PartialEq, Hash, Eq, PartialOrd, Ord)]
pub(crate) struct ProgressionData {
    pub(crate) layer_num: u8,
    pub(crate) resolution: u8,
    pub(crate) component: u16,
    pub(crate) precinct: u64,
}

pub(crate) fn main_progression(
    tiles: &[Tile<'_>],
    changes: &[ProgressionChange],
    cancel: Cancel<'_>,
) -> Result<Option<Vec<ProgressionChange>>> {
    if changes.is_empty() {
        return Ok(None);
    }
    let inherited = tiles
        .iter()
        .filter(|tile| tile.progression_changes.is_empty());
    if inherited.clone().next().is_none() {
        return Ok(None);
    }
    let mut domains = resolution_domains(inherited, cancel)?;
    let mut compact = Vec::new();
    for change in changes {
        cancel.check()?;
        let components = change.component_start..change.component_end;
        let layers = change.layer_end.min(u16::from(u8::MAX)) as u8;
        let mut contributes = false;
        for r in change.resolution_start..change.resolution_end.min(domains.len() as u8) {
            let domain = &mut domains[r as usize];
            domain.validate(change, &components)?;
            if layers != 0 && !components.is_empty() {
                domain.claim(&components, layers, cancel)?;
                contributes |= !domain.active.is_empty();
            }
        }
        if contributes {
            compact.push(*change);
        }
    }
    Ok(Some(compact))
}

pub(crate) fn progression_iterator<'a>(
    tile: &'a Tile<'a>,
    main: Option<&'a [ProgressionChange]>,
    cancel: Cancel<'_>,
) -> Result<ProgressionIterator<'a>> {
    let changes = if tile.progression_changes.is_empty() {
        let Some(changes) = main else {
            let single =
                progression_order_iterator(IteratorInput::new(tile), tile.progression_order)?;
            return Ok(ProgressionIterator(ProgressionIteratorInner::Single(
                single,
            )));
        };
        changes
    } else {
        &tile.progression_changes
    };
    let domains = resolution_domains(iter::once(tile), cancel)?;
    for change in &tile.progression_changes {
        cancel.check()?;
        let components = change.component_start..change.component_end;
        for r in change.resolution_start..change.resolution_end.min(domains.len() as u8) {
            domains[r as usize].validate(change, &components)?;
        }
    }
    Ok(ProgressionIterator(ProgressionIteratorInner::Changes(
        PocIterator {
            tile,
            changes: changes.iter(),
            components: tile.component_tiles().collect(),
            domains,
            layers: None,
            positions: PositionIter::default(),
        },
    )))
}

pub(crate) struct ProgressionIterator<'a>(ProgressionIteratorInner<'a>);

impl ProgressionIterator<'_> {
    pub(crate) fn next(&mut self, cancel: Cancel<'_>) -> Result<Option<ProgressionData>> {
        match &mut self.0 {
            ProgressionIteratorInner::Single(iter) => Ok(iter.next()),
            ProgressionIteratorInner::Changes(iter) => iter.next(cancel),
        }
    }
}

enum ProgressionIteratorInner<'a> {
    Single(Box<dyn Iterator<Item = ProgressionData> + 'a>),
    Changes(PocIterator<'a>),
}

fn resolution_domains<'a>(
    tiles: impl Iterator<Item = &'a Tile<'a>> + Clone,
    cancel: Cancel<'_>,
) -> Result<Vec<ResolutionDomain>> {
    let mut domains = Vec::new();
    let count = tiles.clone().next().map_or(0, |t| t.component_infos.len());
    for idx in 0..count {
        for tile in tiles.clone() {
            cancel.check()?;
            let component = ComponentTile::new(tile, &tile.component_infos[idx]);
            for level in component.resolution_tiles() {
                let r = level.resolution as usize;
                if r == domains.len() {
                    domains.push(ResolutionDomain::default());
                }
                let domain = &mut domains[r];
                let c = idx as u16;
                if level.precincts().is_none() && domain.invalid.last() != Some(&c) {
                    domain.invalid.push(c);
                }
                if level.num_precincts() != 0 && tile.num_layers != 0 {
                    match domain.components.last_mut() {
                        Some(last) if last.index == c => {
                            last.max_layers = last.max_layers.max(tile.num_layers);
                        }
                        _ => domain.components.push(ComponentLayers {
                            index: c,
                            max_layers: tile.num_layers,
                        }),
                    }
                }
            }
        }
    }
    Ok(domains)
}

fn positional(order: ProgressionOrder) -> bool {
    use ProgressionOrder::*;
    !matches!(
        order,
        LayerResolutionComponentPosition | ResolutionLayerComponentPosition
    )
}

struct PocIterator<'a> {
    tile: &'a Tile<'a>,
    changes: core::slice::Iter<'a, ProgressionChange>,
    components: Vec<ComponentTile<'a>>,
    domains: Vec<ResolutionDomain>,
    layers: Option<LayerFirstIter>,
    positions: PositionIter,
}

impl PocIterator<'_> {
    fn next(&mut self, cancel: Cancel<'_>) -> Result<Option<ProgressionData>> {
        loop {
            let packet = match &mut self.layers {
                Some(iter) => iter.next(&self.domains),
                None => self.positions.next(),
            };
            if packet.is_some() {
                return Ok(packet);
            }
            let Some(change) = self.changes.next() else {
                return Ok(None);
            };
            cancel.check()?;
            let layers = change.layer_end.min(u16::from(self.tile.num_layers)) as u8;
            let components = change.component_start
                ..change
                    .component_end
                    .min(self.tile.component_infos.len() as u16);
            if layers == 0
                || change.resolution_start >= change.resolution_end
                || components.is_empty()
            {
                continue;
            }

            use ProgressionOrder::*;
            let order = change.progression_order;
            let positional = positional(order);
            let resolutions =
                change.resolution_start..change.resolution_end.min(self.domains.len() as u8);
            let mut first_layer = layers;
            for r in resolutions.clone() {
                let domain = &mut self.domains[r as usize];
                domain.claim(&components, layers, cancel)?;
                for cell in &mut domain.active {
                    let level = ResolutionTile::new(self.components[cell.component as usize], r);
                    first_layer = first_layer.min(cell.start);
                    if positional {
                        self.positions.add(level, cell, cancel)?;
                    } else {
                        cell.precincts = level.num_precincts();
                    }
                }
            }
            if first_layer == layers {
                continue;
            }

            if positional {
                self.layers = None;
                self.positions.start(order, layers);
            } else {
                self.layers = Some(LayerFirstIter {
                    layer_first: matches!(order, LayerResolutionComponentPosition),
                    layers: first_layer..layers,
                    layer: first_layer,
                    resolution: resolutions.start,
                    resolutions,
                    index: 0,
                    precinct: 0,
                });
            }
        }
    }
}

fn progression_order_iterator<'a>(
    input: IteratorInput<'a>,
    progression_order: ProgressionOrder,
) -> Result<Box<dyn Iterator<Item = ProgressionData> + 'a>> {
    Ok(match progression_order {
        ProgressionOrder::LayerResolutionComponentPosition => {
            Box::new(layer_resolution_component_position_progression(input))
        }
        ProgressionOrder::ResolutionLayerComponentPosition => {
            Box::new(resolution_layer_component_position_progression(input))
        }
        ProgressionOrder::ResolutionPositionComponentLayer => Box::new(
            resolution_position_component_layer_progression(input)
                .ok_or(DecodingError::InvalidProgressionIterator)?,
        ),
        ProgressionOrder::PositionComponentResolutionLayer => Box::new(
            position_component_resolution_layer_progression(input)
                .ok_or(DecodingError::InvalidProgressionIterator)?,
        ),
        ProgressionOrder::ComponentPositionResolutionLayer => Box::new(
            component_position_resolution_layer_progression(input)
                .ok_or(DecodingError::InvalidProgressionIterator)?,
        ),
    })
}

struct IteratorInput<'a> {
    layers: (u8, u8),
    tile: &'a Tile<'a>,
    resolutions: (u8, u8),
    components: (u16, u16),
}

impl<'a> IteratorInput<'a> {
    fn new(tile: &'a Tile<'a>) -> Self {
        Self::new_with_custom_bounds(tile, (0, u8::MAX), (0, u8::MAX), (0, u16::MAX))
    }

    fn new_with_custom_bounds(
        tile: &'a Tile<'a>,
        mut resolutions: (u8, u8),
        mut layers: (u8, u8),
        mut components: (u16, u16),
    ) -> Self {
        let max_resolution = tile
            .component_infos
            .iter()
            .map(|c| c.coding_style.parameters.num_resolution_levels)
            .max()
            .unwrap_or(0);
        let max_layer = tile.num_layers;
        let max_component = tile.component_infos.len() as u16;

        resolutions.1 = resolutions.1.min(max_resolution);
        layers.1 = layers.1.min(max_layer);
        components.1 = components.1.min(max_component);

        Self {
            layers,
            tile,
            resolutions,
            components,
        }
    }

    fn min_layer(&self) -> u8 {
        self.layers.0
    }

    fn max_layer(&self) -> u8 {
        self.layers.1
    }

    fn min_resolution(&self) -> u8 {
        self.resolutions.0
    }

    fn total_max_resolution(&self) -> u8 {
        self.resolutions.1
    }

    fn max_resolution(&self, component_idx: u16) -> u8 {
        self.total_max_resolution()
            // `resolutions.1` is the maximum over all components.
            .min(self.tile.component_infos[component_idx as usize].num_resolution_levels())
    }

    fn min_comp(&self) -> u16 {
        self.components.0
    }

    fn max_comp(&self) -> u16 {
        self.components.1
    }

    fn is_empty(&self) -> bool {
        self.layers.0 >= self.layers.1
            || self.resolutions.0 >= self.resolutions.1
            || self.components.0 >= self.components.1
    }

    fn component_tiles(&self) -> Vec<ComponentTile<'a>> {
        self.tile
            .component_infos
            .iter()
            .map(|c| ComponentTile::new(self.tile, c))
            .collect::<Vec<_>>()
    }

    fn num_precincts(
        &self,
        component_tiles: &[ComponentTile<'a>],
        component_idx: u16,
        resolution: u8,
    ) -> u64 {
        if component_idx >= self.max_comp() || resolution >= self.max_resolution(component_idx) {
            return 0;
        }

        ResolutionTile::new(component_tiles[component_idx as usize], resolution).num_precincts()
    }
}

fn layer_resolution_component_position_progression<'a>(
    input: IteratorInput<'a>,
) -> impl Iterator<Item = ProgressionData> + 'a {
    let component_tiles = input.component_tiles();

    let mut layer = input.min_layer();
    let mut resolution = input.min_resolution();
    let mut component_idx = input.min_comp();
    let mut num_precincts = input.num_precincts(&component_tiles, component_idx, resolution);
    let mut precinct = 0;

    iter::from_fn(move || {
        if input.is_empty() || layer >= input.max_layer() {
            return None;
        }

        while precinct == num_precincts {
            precinct = 0;
            component_idx += 1;

            if component_idx == input.max_comp() {
                component_idx = input.min_comp();
                resolution += 1;

                if resolution == input.total_max_resolution() {
                    resolution = input.min_resolution();
                    layer += 1;

                    if layer == input.max_layer() {
                        return None;
                    }
                }
            }

            num_precincts = input.num_precincts(&component_tiles, component_idx, resolution);
        }

        let data = ProgressionData {
            layer_num: layer,
            resolution,
            component: component_idx,
            precinct,
        };

        precinct += 1;

        Some(data)
    })
}

fn resolution_layer_component_position_progression<'a>(
    input: IteratorInput<'a>,
) -> impl Iterator<Item = ProgressionData> + 'a {
    let component_tiles = input.component_tiles();

    let mut layer = input.min_layer();
    let mut resolution = input.min_resolution();
    let mut component_idx = input.min_comp();
    let mut num_precincts = input.num_precincts(&component_tiles, component_idx, resolution);
    let mut precinct = 0;

    iter::from_fn(move || {
        if input.is_empty() || resolution >= input.total_max_resolution() {
            return None;
        }

        while precinct == num_precincts {
            precinct = 0;
            component_idx += 1;

            if component_idx == input.max_comp() {
                component_idx = input.min_comp();
                layer += 1;

                if layer == input.max_layer() {
                    layer = input.min_layer();
                    resolution += 1;

                    if resolution == input.total_max_resolution() {
                        return None;
                    }
                }
            }

            num_precincts = input.num_precincts(&component_tiles, component_idx, resolution);
        }

        let data = ProgressionData {
            layer_num: layer,
            resolution,
            component: component_idx,
            precinct,
        };

        precinct += 1;

        Some(data)
    })
}

fn resolution_position_component_layer_progression<'a>(
    input: IteratorInput<'a>,
) -> Option<impl Iterator<Item = ProgressionData> + 'a> {
    position_progression_common(input, |p, s| {
        p.resolution
            .cmp(&s.resolution)
            .then_with(|| p.precinct_y.cmp(&s.precinct_y))
            .then_with(|| p.precinct_x.cmp(&s.precinct_x))
            .then_with(|| p.component_idx.cmp(&s.component_idx))
            .then_with(|| p.precinct_idx.cmp(&s.precinct_idx))
    })
}

fn position_component_resolution_layer_progression<'a>(
    input: IteratorInput<'a>,
) -> Option<impl Iterator<Item = ProgressionData> + 'a> {
    position_progression_common(input, |p, s| {
        p.precinct_y
            .cmp(&s.precinct_y)
            .then_with(|| p.precinct_x.cmp(&s.precinct_x))
            .then_with(|| p.component_idx.cmp(&s.component_idx))
            .then_with(|| p.resolution.cmp(&s.resolution))
            .then_with(|| p.precinct_idx.cmp(&s.precinct_idx))
    })
}

fn component_position_resolution_layer_progression<'a>(
    input: IteratorInput<'a>,
) -> Option<impl Iterator<Item = ProgressionData> + 'a> {
    position_progression_common(input, |p, s| {
        p.component_idx
            .cmp(&s.component_idx)
            .then_with(|| p.precinct_y.cmp(&s.precinct_y))
            .then_with(|| p.precinct_x.cmp(&s.precinct_x))
            .then_with(|| p.resolution.cmp(&s.resolution))
            .then_with(|| p.precinct_idx.cmp(&s.precinct_idx))
    })
}

fn position_progression_common<'a>(
    input: IteratorInput<'a>,
    sort: impl FnMut(&PrecinctStore, &PrecinctStore) -> Ordering,
) -> Option<impl Iterator<Item = ProgressionData> + 'a> {
    let component_tiles = input.component_tiles();
    let mut elements = vec![];

    for component_idx in input.min_comp()..input.max_comp() {
        let component_tile = component_tiles[component_idx as usize];

        for resolution in input.min_resolution()..input.max_resolution(component_idx) {
            let resolution_tile = ResolutionTile::new(component_tile, resolution);

            elements.extend(resolution_tile.precincts()?.map(|d| PrecinctStore {
                precinct_y: d.r_y,
                precinct_x: d.r_x,
                component_idx,
                resolution,
                precinct_idx: d.idx,
            }));
        }
    }

    elements.sort_by(sort);

    Some(elements.into_iter().flat_map(move |e| {
        (input.min_layer()..input.max_layer()).map(move |layer| ProgressionData {
            layer_num: layer,
            resolution: e.resolution,
            component: e.component_idx,
            precinct: e.precinct_idx,
        })
    }))
}

struct PrecinctStore {
    resolution: u8,
    precinct_y: u32,
    precinct_x: u32,
    component_idx: u16,
    precinct_idx: u64,
}

struct ComponentLayers {
    index: u16,
    max_layers: u8,
}

#[derive(Default)]
struct ResolutionDomain {
    components: Vec<ComponentLayers>,
    invalid: Vec<u16>,
    minimum: Vec<u8>,
    active: Vec<ActiveComponent>,
}

impl ResolutionDomain {
    fn validate(&self, change: &ProgressionChange, components: &Range<u16>) -> Result<()> {
        if positional(change.progression_order) && intersects(&self.invalid, components) {
            return Err(DecodingError::InvalidProgressionIterator.into());
        }
        Ok(())
    }

    fn claim(&mut self, components: &Range<u16>, layers: u8, cancel: Cancel<'_>) -> Result<()> {
        self.active.clear();
        if self.minimum.is_empty() {
            let first = self
                .components
                .partition_point(|c| c.index < components.start);
            if self
                .components
                .get(first)
                .is_none_or(|c| c.index >= components.end)
            {
                return Ok(());
            }
            self.minimum.resize(2 * self.components.len() - 1, 0);
        }
        claim_components(
            &mut self.minimum,
            &self.components,
            components,
            layers,
            &mut self.active,
            cancel,
        )
    }
}

struct ActiveComponent {
    component: u16,
    start: u8,
    precincts: u64,
}

fn intersects(components: &[u16], range: &Range<u16>) -> bool {
    let first = components.partition_point(|&c| c < range.start);
    components.get(first).is_some_and(|&c| c < range.end)
}

fn claim_components(
    tree: &mut [u8],
    components: &[ComponentLayers],
    range: &Range<u16>,
    layers: u8,
    active: &mut Vec<ActiveComponent>,
    cancel: Cancel<'_>,
) -> Result<()> {
    if tree[0] >= layers
        || components[0].index >= range.end
        || components[components.len() - 1].index < range.start
    {
        return Ok(());
    }
    if components.len() == 1 {
        cancel.check()?;
        active.push(ActiveComponent {
            component: components[0].index,
            start: tree[0],
            precincts: 0,
        });
        // A fully covered component can be skipped for every subsequent change.
        tree[0] = if layers >= components[0].max_layers {
            u8::MAX
        } else {
            layers
        };
        return Ok(());
    }

    let mid = components.len() / 2;
    let (left, right) = tree[1..].split_at_mut(2 * mid - 1);
    claim_components(left, &components[..mid], range, layers, active, cancel)?;
    claim_components(right, &components[mid..], range, layers, active, cancel)?;
    tree[0] = left[0].min(right[0]);
    Ok(())
}

struct LayerFirstIter {
    layer_first: bool,
    layers: Range<u8>,
    layer: u8,
    resolutions: Range<u8>,
    resolution: u8,
    index: usize,
    precinct: u64,
}

impl LayerFirstIter {
    fn next(&mut self, domains: &[ResolutionDomain]) -> Option<ProgressionData> {
        while self.layer < self.layers.end && self.resolution < self.resolutions.end {
            let active = &domains[self.resolution as usize].active;
            while let Some(cell) = active.get(self.index) {
                if cell.start <= self.layer && self.precinct < cell.precincts {
                    let packet = ProgressionData {
                        layer_num: self.layer,
                        resolution: self.resolution,
                        component: cell.component,
                        precinct: self.precinct,
                    };
                    self.precinct += 1;
                    return Some(packet);
                }
                self.precinct = 0;
                self.index += 1;
            }
            self.index = 0;
            if self.layer_first {
                self.resolution += 1;
                if self.resolution == self.resolutions.end {
                    self.resolution = self.resolutions.start;
                    self.layer += 1;
                }
            } else {
                self.layer += 1;
                if self.layer == self.layers.end {
                    self.layer = self.layers.start;
                    self.resolution += 1;
                }
            }
        }
        None
    }
}

#[derive(Default)]
struct PositionIter {
    precincts: Vec<(PrecinctStore, u8)>,
    layers: u8,
}

impl PositionIter {
    fn add(
        &mut self,
        level: ResolutionTile<'_>,
        cell: &ActiveComponent,
        cancel: Cancel<'_>,
    ) -> Result<()> {
        let precincts = level
            .precincts()
            .ok_or(DecodingError::InvalidProgressionIterator)?;
        for p in precincts {
            if self.precincts.len().is_multiple_of(crate::cancel::CHUNK) {
                cancel.check()?;
            }
            self.precincts.push((
                PrecinctStore {
                    resolution: level.resolution,
                    precinct_y: p.r_y,
                    precinct_x: p.r_x,
                    component_idx: cell.component,
                    precinct_idx: p.idx,
                },
                cell.start,
            ));
        }
        Ok(())
    }

    fn start(&mut self, order: ProgressionOrder, layers: u8) {
        use ProgressionOrder::*;
        self.layers = layers;
        self.precincts.sort_unstable_by_key(|(p, _)| {
            let r = u32::from(p.resolution);
            let c = u32::from(p.component_idx);
            let (y, x) = (p.precinct_y, p.precinct_x);
            core::cmp::Reverse(match order {
                ResolutionPositionComponentLayer => (r, y, x, c, p.precinct_idx),
                PositionComponentResolutionLayer => (y, x, c, r, p.precinct_idx),
                ComponentPositionResolutionLayer => (c, y, x, r, p.precinct_idx),
                _ => unreachable!(),
            })
        });
    }

    fn next(&mut self) -> Option<ProgressionData> {
        let (p, layer) = self.precincts.last_mut()?;
        let packet = ProgressionData {
            layer_num: *layer,
            resolution: p.resolution,
            component: p.component_idx,
            precinct: p.precinct_idx,
        };
        *layer += 1;
        if *layer == self.layers {
            self.precincts.pop();
        }
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::DecodeError;
    use crate::j2c::decode::DecompositionStorage;
    use crate::j2c::{parse_raw, segment, tile};
    use crate::reader::BitReader;
    use crate::{CancelHandle, DecodeSettings};
    use ProgressionOrder::*;
    use alloc::collections::BTreeSet;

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

    const MULTI_PRECINCT_CODESTREAM: &[u8] = &[
        0xff, 0x4f, 0xff, 0x51, 0x00, 0x2f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00,
        0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00,
        0x00, 0x60, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x07, 0x01, 0x01,
        0x07, 0x01, 0x01, 0x07, 0x01, 0x01, 0xff, 0x52, 0x00, 0x0f, 0x01, 0x00, 0x00, 0x03, 0x00,
        0x02, 0x04, 0x04, 0x00, 0x01, 0x44, 0x54, 0x55, 0xff, 0x5c, 0x00, 0x0a, 0x40, 0x40, 0x48,
        0x48, 0x50, 0x48, 0x48, 0x50, 0xff, 0x90, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0e,
        0x00, 0x01, 0xff, 0x93, 0xff, 0xd9,
    ];

    fn reference(tile: &Tile<'_>) -> Vec<ProgressionData> {
        let mut seen = BTreeSet::new();
        tile.progression_changes
            .iter()
            .flat_map(|change| {
                let input = IteratorInput::new_with_custom_bounds(
                    tile,
                    (change.resolution_start, change.resolution_end),
                    (0, u8::try_from(change.layer_end).unwrap_or(u8::MAX)),
                    (change.component_start, change.component_end),
                );
                progression_order_iterator(input, change.progression_order).unwrap()
            })
            .filter(|packet| seen.insert(*packet))
            .collect()
    }

    #[test]
    fn overlapping_changes_match_first_occurrence() {
        let stream = parse_raw(MULTI_PRECINCT_CODESTREAM, &DecodeSettings::default()).unwrap();
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let tile = &mut tiles[0];
        tile.component_infos
            .resize(260, tile.component_infos[0].clone());
        tile.rect.x0 = 1;
        tile.component_infos[255].size_info.horizontal_resolution = 200;
        tile.component_infos[256].size_info.horizontal_resolution = 2;
        tile.component_infos[257].size_info.vertical_resolution = 3;
        let params = &mut tile.component_infos[258].coding_style.parameters;
        params.num_resolution_levels = 2;
        params.num_decomposition_levels = 1;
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
                    change(254..259, 0..2, 2, first),
                    change(255..260, 1..3, 1, second),
                    change(256..256, 0..3, 3, second),
                    change(253..260, 1..1, 3, first),
                    change(253..260, 0..3, 0, second),
                    change(254..258, 0..2, 1, second),
                    change(253..300, 0..5, 300, second),
                ];
                let expected = reference(tile);
                let check = |mut packets: ProgressionIterator<'_>| {
                    for &packet in &expected {
                        assert_eq!(
                            packets.next(Cancel(None)).unwrap(),
                            Some(packet),
                            "{first:?} then {second:?}"
                        );
                    }
                    assert_eq!(packets.next(Cancel(None)).unwrap(), None);
                    assert_eq!(packets.next(Cancel(None)).unwrap(), None);
                };
                check(progression_iterator(tile, None, Cancel(None)).unwrap());
                let changes = core::mem::take(&mut tile.progression_changes);
                let main =
                    main_progression(core::slice::from_ref(tile), &changes, Cancel(None)).unwrap();
                assert_eq!(main.as_ref().unwrap().len(), 3);
                check(progression_iterator(tile, main.as_deref(), Cancel(None)).unwrap());
            }
        }
    }

    #[test]
    fn inherited_changes_only_cover_existing_layers() {
        let stream = parse_raw(MULTI_PRECINCT_CODESTREAM, &DecodeSettings::default()).unwrap();
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        tiles.resize(3, tiles[0].clone());
        for (i, tile) in tiles.iter_mut().enumerate() {
            tile.component_infos.truncate(2);
            tile.num_layers = if i == 0 { 1 } else { 32 };
            let params = &mut tile.component_infos[0].coding_style.parameters;
            params.num_resolution_levels = if i == 0 { 9 } else { 1 };
            params.num_decomposition_levels = params.num_resolution_levels - 1;
            params.precinct_exponents.resize(9, (15, 15));
        }
        let order = LayerResolutionComponentPosition;
        let mut changes = vec![change(0..2, 0..9, 1, order)];
        changes.extend((2..=32).map(|layers| change(0..1, 1..9, layers, order)));
        changes.push(change(0..2, 0..3, 32, order));
        let compacted = main_progression(&tiles, &changes, Cancel(None))
            .unwrap()
            .unwrap();
        assert_eq!(compacted.len(), 2);
        for tile in &mut tiles {
            tile.progression_changes.clone_from(&changes);
            let expected = reference(tile);
            tile.progression_changes.clear();
            let mut packets = progression_iterator(tile, Some(&compacted), Cancel(None)).unwrap();
            for packet in expected {
                assert_eq!(packets.next(Cancel(None)).unwrap(), Some(packet));
            }
            assert_eq!(packets.next(Cancel(None)).unwrap(), None);
        }
    }

    #[test]
    fn sparse_layer_coverage() {
        let stream = parse_raw(MULTI_PRECINCT_CODESTREAM, &DecodeSettings::default()).unwrap();
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let tile = &mut tiles[0];
        let mut domains = resolution_domains(iter::once(&*tile), Cancel(None)).unwrap();
        let domain = &mut domains[0];
        domain.claim(&(0..1), 2, Cancel(None)).unwrap();
        domain.claim(&(1..3), 1, Cancel(None)).unwrap();
        assert_eq!(domain.minimum[0], 1);
        domain.claim(&(1..3), 2, Cancel(None)).unwrap();
        assert_eq!(domain.minimum[0], 2);

        let count = 16384_u16;
        tile.component_infos
            .resize(usize::from(count), tile.component_infos[0].clone());
        let order = LayerResolutionComponentPosition;
        for c in 0..count {
            tile.progression_changes
                .push(change(c..c + 1, 0..1, 1 + c % 2, order));
        }
        for _ in 0..count {
            tile.progression_changes.extend([
                change(0..count, 0..1, 1, order),
                change(0..count, 0..1, 0, order),
                change(count..u16::MAX, 0..1, 3, order),
                change(0..count, 3..4, 3, order),
            ]);
        }
        tile.progression_changes
            .push(change(0..count, 0..1, 2, order));
        let precincts =
            ResolutionTile::new(tile.component_tiles().next().unwrap(), 0).num_precincts();
        let mut packets = progression_iterator(tile, None, Cancel(None)).unwrap();
        let mut total = 0;
        while packets.next(Cancel(None)).unwrap().is_some() {
            total += 1;
        }
        assert_eq!(total, 2 * u64::from(count) * precincts);
    }

    #[test]
    fn covered_positional_change_checks_precinct_layout() {
        for strict in [true, false] {
            for layers in [0, 1] {
                for local in [true, false] {
                    let settings = DecodeSettings {
                        strict,
                        ..DecodeSettings::default()
                    };
                    let mut data = MULTI_PRECINCT_CODESTREAM.to_vec();
                    let marker = [
                        0xff, 0x5f, 0, 16, 1, 0, 0, 1, 2, 1, 0, 1, 0, 0, layers, 2, 1, 2,
                    ];
                    let sot = data.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
                    let offset = if local {
                        data[sot + 9] += marker.len() as u8;
                        sot + 12
                    } else {
                        sot
                    };
                    data.splice(offset..offset, marker);
                    let precinct = data.iter_mut().find(|byte| **byte == 0x54).unwrap();
                    *precinct = 0x40;
                    let image = crate::Image::new(&data, &settings).unwrap();
                    assert_eq!(
                        image.decode(&mut crate::DecoderContext::default()).err(),
                        Some(DecodeError::Decoding(
                            DecodingError::InvalidProgressionIterator
                        ))
                    );
                }
            }
        }
    }

    #[test]
    fn empty_changes_cancel_or_exhaust_across_tile_parts() {
        let mut stream = parse_raw(MULTI_PRECINCT_CODESTREAM, &DecodeSettings::default()).unwrap();
        stream.header.strict = false;
        let mut tiles = tile::parse(&mut BitReader::new(stream.data), &stream.header).unwrap();
        let tile = &mut tiles[0];
        tile.progression_changes = vec![change(0..3, 0..3, 0, LayerResolutionComponentPosition)];
        tile.tile_parts = vec![
            tile::TilePart::Merged(tile::MergedTilePart {
                data: BitReader::new(&[0])
            });
            2
        ];
        let mut packets = progression_iterator(tile, None, Cancel(None)).unwrap();
        let cancel = CancelHandle::new(|| true);
        assert_eq!(
            packets.next(Cancel(Some(&cancel))),
            Err(DecodeError::Cancelled)
        );
        let packets = progression_iterator(tile, None, Cancel(None)).unwrap();
        segment::parse(
            tile,
            packets,
            &stream.header,
            &mut DecompositionStorage::default(),
            Cancel(None),
        )
        .unwrap();
    }
}
