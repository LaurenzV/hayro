use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::{self, Vec};
use core::ops::Range;
use core::{iter, mem, option, slice};

use super::codestream::{Header, ProgressionChange, ProgressionOrder};
use super::tile::{ComponentTile, ResolutionTile, Tile};
use crate::cancel::Cancel;
use crate::error::Result;

pub(crate) struct ProgressionIterator<'a> {
    tile: &'a Tile<'a>,
    changes: iter::Chain<
        option::IntoIter<ProgressionChange>,
        iter::Copied<slice::Iter<'a, ProgressionChange>>,
    >,
    next_layers: NextLayers,
    packets: Box<dyn Iterator<Item = ProgressionData> + 'a>,
}

impl<'a> ProgressionIterator<'a> {
    pub(crate) fn new(tile: &'a Tile<'a>, header: &'a Header) -> Self {
        let changes = if tile.progression_changes.is_empty() {
            &header.progression_changes
        } else {
            &tile.progression_changes
        };
        let default = changes.is_empty().then_some(ProgressionChange {
            resolution_start: 0,
            component_start: 0,
            layer_end: u16::MAX,
            resolution_end: u8::MAX,
            component_end: u16::MAX,
            progression_order: tile.progression_order,
        });

        let max_resolution_levels = tile
            .component_infos
            .iter()
            .map(|info| info.num_resolution_levels())
            .max()
            .unwrap_or(0);
        let next_layers = NextLayers::new(
            max_resolution_levels,
            tile.component_infos.len(),
            |resolution, component| {
                resolution < tile.component_infos[component].num_resolution_levels()
                    && resolution_tile(tile, component, resolution).num_precincts() > 0
            },
        );

        Self {
            tile,
            changes: default.into_iter().chain(changes.iter().copied()),
            next_layers,
            packets: Box::new(iter::empty()),
        }
    }

    pub(crate) fn next(&mut self, cancel: Cancel<'_>) -> Result<Option<ProgressionData>> {
        loop {
            if let Some(packet) = self.packets.next() {
                return Ok(Some(packet));
            }

            let Some(change) = self.changes.next() else {
                return Ok(None);
            };

            cancel.check()?;

            let mut levels = Vec::new();
            self.next_layers.claim(
                &change,
                self.tile.num_layers,
                |resolution, component, layers| {
                    levels.push(Level {
                        tile: resolution_tile(self.tile, component, resolution),
                        component: component as u16,
                        layers,
                    });
                },
            );
            self.packets = packets(levels, change.progression_order);
        }
    }
}

#[derive(Default, Copy, Clone, Debug, PartialEq, Hash, Eq, PartialOrd, Ord)]
pub(crate) struct ProgressionData {
    pub(crate) layer_num: u8,
    pub(crate) resolution: u8,
    pub(crate) component: u16,
    pub(crate) precinct: u64,
}

/// The first missing layer of each component, for each resolution.
///
/// Layers always start at zero, so this is enough to tell which packets were already included.
pub(crate) struct NextLayers(Vec<Vec<u8>>);

impl NextLayers {
    pub(crate) fn new(
        resolution_levels: u8,
        num_components: usize,
        has_packets: impl Fn(u8, usize) -> bool,
    ) -> Self {
        let row = |resolution| {
            (0..num_components)
                .map(|component| {
                    if has_packets(resolution, component) {
                        0
                    } else {
                        u8::MAX
                    }
                })
                .collect()
        };

        Self((0..resolution_levels).map(row).collect())
    }

    pub(crate) fn claim(
        &mut self,
        change: &ProgressionChange,
        num_layers: u8,
        mut on_claim: impl FnMut(u8, usize, Range<u8>),
    ) {
        let layer_end = change.layer_end.min(u16::from(num_layers)) as u8;

        for resolution in change.resolution_start..change.resolution_end {
            let Some(row) = self.0.get_mut(usize::from(resolution)) else {
                break;
            };

            let start = usize::from(change.component_start);
            let end = usize::from(change.component_end).min(row.len());
            let Some(next_layers) = row.get_mut(start..end) else {
                break;
            };

            // Unlike `all`, this is vectorized, which matters for files with thousands of
            // components and redundant changes.
            if next_layers.iter().fold(u8::MAX, |min, &l| min.min(l)) >= layer_end {
                continue;
            }

            for (component, next_layer) in (start..).zip(next_layers) {
                if *next_layer < layer_end {
                    let layers = mem::replace(next_layer, layer_end)..layer_end;
                    on_claim(resolution, component, layers);
                }
            }
        }
    }
}

fn resolution_tile<'a>(tile: &'a Tile<'a>, component: usize, resolution: u8) -> ResolutionTile<'a> {
    let info = &tile.component_infos[component];

    ResolutionTile::new(ComponentTile::new(tile, info), resolution)
}

#[derive(Clone)]
struct Level<'a> {
    tile: ResolutionTile<'a>,
    component: u16,
    layers: Range<u8>,
}

impl Level<'_> {
    fn packet(&self, layer_num: u8, precinct: u64) -> ProgressionData {
        ProgressionData {
            layer_num,
            resolution: self.tile.resolution,
            component: self.component,
            precinct,
        }
    }
}

fn packets<'a>(
    mut levels: Vec<Level<'a>>,
    order: ProgressionOrder,
) -> Box<dyn Iterator<Item = ProgressionData> + 'a> {
    use ProgressionOrder::*;

    match order {
        LayerResolutionComponentPosition => Box::new(by_layer(levels)),
        ResolutionLayerComponentPosition => {
            Box::new(group_by(&levels, |l| l.tile.resolution).flat_map(by_layer))
        }
        ResolutionPositionComponentLayer => {
            Box::new(group_by(&levels, |l| l.tile.resolution).flat_map(by_position))
        }
        PositionComponentResolutionLayer => Box::new(by_position(levels)),
        ComponentPositionResolutionLayer => {
            levels.sort_by_key(|l| l.component);
            Box::new(group_by(&levels, |l| l.component).flat_map(by_position))
        }
    }
}

fn group_by<'a, K: PartialEq>(
    levels: &[Level<'a>],
    key: impl Fn(&Level<'a>) -> K,
) -> vec::IntoIter<Vec<Level<'a>>> {
    levels
        .chunk_by(|a, b| key(a) == key(b))
        .map(<[_]>::to_vec)
        .collect::<Vec<_>>()
        .into_iter()
}

fn by_layer(levels: Vec<Level<'_>>) -> impl Iterator<Item = ProgressionData> {
    let levels: Rc<[Level<'_>]> = levels.into();
    let start = levels.iter().map(|l| l.layers.start).min().unwrap_or(0);
    let end = levels.first().map_or(0, |l| l.layers.end);

    (start..end).flat_map(move |layer| {
        let levels = levels.clone();

        (0..levels.len())
            .filter_map(move |i| {
                let level = &levels[i];
                level.layers.contains(&layer).then(|| level.clone())
            })
            .flat_map(move |level| {
                (0..level.tile.num_precincts()).map(move |precinct| level.packet(layer, precinct))
            })
    })
}

fn by_position(mut levels: Vec<Level<'_>>) -> impl Iterator<Item = ProgressionData> {
    levels.sort_by_key(|l| (l.component, l.tile.resolution));

    let mut precincts = levels
        .iter()
        .enumerate()
        .flat_map(|(i, level)| {
            level
                .tile
                .precincts()
                .map(move |p| (p.r_y, p.r_x, i, p.idx))
        })
        .collect::<Vec<_>>();
    precincts.sort();

    precincts.into_iter().flat_map(move |(_, _, i, precinct)| {
        let level = levels[i].clone();

        level
            .layers
            .clone()
            .map(move |layer| level.packet(layer, precinct))
    })
}
