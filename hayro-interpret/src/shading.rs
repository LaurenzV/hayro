//! PDF shadings.

use crate::CacheKey;
use crate::cache::Cache;
use crate::canvas;
use crate::color::{ColorComponents, ColorSpace};
use crate::function::{Function, interpolate};
use crate::util::{Float32Ext, PointExt, RectExt};
use hayro_syntax::bit_reader::BitReader;
use hayro_syntax::object::Array;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Object;
use hayro_syntax::object::Rect;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::{
    BACKGROUND, BBOX, BITS_PER_COMPONENT, BITS_PER_COORDINATE, BITS_PER_FLAG, COLORSPACE, COORDS,
    DECODE, DOMAIN, EXTEND, FUNCTION, MATRIX, SHADING_TYPE, VERTICES_PER_ROW,
};
use kurbo::{Affine, BezPath, Point, Shape};
use smallvec::{SmallVec, smallvec};
use std::sync::Arc;

/// A PDF shading.
#[derive(Clone, Debug)]
pub struct Shading {
    cache_key: u128,
    /// The type of shading.
    pub shading_type: Arc<ShadingType>,
    /// The color space of the shading.
    pub color_space: ColorSpace,
    /// A clip path that should be applied to the shading.
    pub clip_path: Option<BezPath>,
    /// The background color of the shading.
    pub background: Option<SmallVec<[f32; 4]>>,
    pub(crate) mesh_bounds: Option<kurbo::Rect>,
}

impl Shading {
    pub(crate) fn new(dict: &Dict<'_>, stream: Option<&Stream<'_>>, cache: &Cache) -> Option<Self> {
        let cache_key = stream.map_or_else(|| dict.cache_key(), |s| s.cache_key());

        cache.get_or_insert_with(cache_key, || Self::parse(dict, stream, cache, cache_key))
    }

    fn parse(
        dict: &Dict<'_>,
        stream: Option<&Stream<'_>>,
        cache: &Cache,
        cache_key: u128,
    ) -> Option<Self> {
        let shading_num = dict.get::<u8>(SHADING_TYPE)?;

        let color_space = ColorSpace::new(dict.get(COLORSPACE)?, cache)?;

        let (shading_type, mesh_bounds) = match shading_num {
            1 => {
                let domain = dict.get::<[f32; 4]>(DOMAIN).unwrap_or([0.0, 1.0, 0.0, 1.0]);
                let matrix = dict
                    .get::<[f64; 6]>(MATRIX)
                    .map(Affine::new)
                    .unwrap_or_default();
                let function = read_function(dict, &color_space)?;

                let shading_type = ShadingType::FunctionBased {
                    domain,
                    matrix,
                    function,
                };

                (shading_type, None)
            }
            2 | 3 => {
                let domain = dict.get::<[f32; 2]>(DOMAIN).unwrap_or([0.0, 1.0]);
                let function = read_function(dict, &color_space)?;
                let extend = dict.get::<[bool; 2]>(EXTEND).unwrap_or([false, false]);
                let (coords, invalid) = if shading_num == 2 {
                    let read = dict.get::<[f32; 4]>(COORDS)?;
                    let invalid = (read[0] - read[2]).is_nearly_zero()
                        && (read[1] - read[3]).is_nearly_zero();
                    ([read[0], read[1], read[2], read[3], 0.0, 0.0], invalid)
                } else {
                    let read = dict.get::<[f32; 6]>(COORDS)?;
                    let invalid = (read[0] - read[3]).is_nearly_zero()
                        && (read[1] - read[4]).is_nearly_zero()
                        && (read[2] - read[5]).is_nearly_zero();
                    (read, invalid)
                };

                let axial = shading_num == 2;

                let shading_type = if invalid {
                    ShadingType::Dummy
                } else {
                    ShadingType::RadialAxial {
                        domain,
                        function,
                        extend,
                        coords,
                        axial,
                    }
                };

                (shading_type, None)
            }
            4..=7 => {
                let data = stream?.decoded_data().ok()?;
                let bp_coord = dict.get::<u8>(BITS_PER_COORDINATE)?;
                let bp_comp = dict.get::<u8>(BITS_PER_COMPONENT)?;
                let bpf = if shading_num == 5 {
                    0
                } else {
                    dict.get::<u8>(BITS_PER_FLAG)?
                };
                let function = read_function(dict, &color_space);
                let decode = dict
                    .get::<Array<'_>>(DECODE)?
                    .iter::<f32>()
                    .collect::<Vec<_>>();
                let mesh =
                    MeshReader::new(&data, bp_coord, bp_comp, bpf, &decode, function.is_some())?;

                match shading_num {
                    4 => {
                        let (triangles, bounds) = read_free_form_triangles(mesh)?;
                        (
                            ShadingType::TriangleMesh {
                                triangles,
                                function,
                            },
                            bounds,
                        )
                    }
                    5 => {
                        let vertices_per_row = dict.get::<u32>(VERTICES_PER_ROW)?;
                        let (triangles, bounds) = read_lattice_triangles(mesh, vertices_per_row)?;
                        (
                            ShadingType::TriangleMesh {
                                triangles,
                                function,
                            },
                            bounds,
                        )
                    }
                    _ => {
                        let kind = if shading_num == 6 {
                            PatchKind::Coons
                        } else {
                            PatchKind::TensorProduct
                        };
                        let (patches, bounds) = read_patch_mesh(mesh, kind)?;
                        (ShadingType::PatchMesh { patches, function }, bounds)
                    }
                }
            }
            _ => return None,
        };

        let bbox = dict.get::<Rect>(BBOX).map(|r| r.to_kurbo());
        let background = dict
            .get::<Array<'_>>(BACKGROUND)
            .map(|a| a.iter::<f32>().collect::<SmallVec<_>>());

        Some(Self {
            cache_key,
            shading_type: Arc::new(shading_type),
            color_space,
            clip_path: bbox.map(|r| r.to_path(0.1)),
            background,
            mesh_bounds,
        })
    }
}

impl CacheKey for Shading {
    fn cache_key(&self) -> u128 {
        self.cache_key
    }
}

/// A type of shading.
#[derive(Debug)]
pub enum ShadingType {
    /// A function-based shading.
    FunctionBased {
        /// The domain of the function.
        domain: [f32; 4],
        /// A transform to apply to the shading.
        matrix: Affine,
        /// The function that should be used to evaluate the shading.
        function: ShadingFunction,
    },
    /// A radial-axial shading.
    RadialAxial {
        /// `x0 y0 x1 y1` for axial shadings, `x0 y0 r0 x1 y1 r1` for radial ones.
        coords: [f32; 6],
        /// The domain of the shading.
        domain: [f32; 2],
        /// The function forming the basis of the shading.
        function: ShadingFunction,
        /// The extends in the left/right direction of the shading.
        extend: [bool; 2],
        /// Whether the shading is axial or radial.
        axial: bool,
    },
    /// A triangle-mesh shading.
    TriangleMesh {
        /// The triangles making up the shading.
        triangles: Vec<Triangle>,
        /// An optional function used for calculating the sampled color values.
        function: Option<ShadingFunction>,
    },
    /// A coons-patch-mesh or tensor-product-patch-mesh shading.
    PatchMesh {
        /// The patches that make up the shading.
        patches: Vec<Patch>,
        /// An optional function used for calculating the sampled color values.
        function: Option<ShadingFunction>,
    },
    /// A dummy shading that should just be drawn transparent.
    Dummy,
}

/// The function supplied to a shading.
#[derive(Debug, Clone)]
pub enum ShadingFunction {
    /// A single function for all components.
    Single(Function),
    /// Multiple 1-in, 1-out functions, one for each color component.
    Multiple(Vec<Function>),
}

impl ShadingFunction {
    /// The number of output values of the shading function.
    pub fn num_outputs(&self) -> usize {
        match self {
            Self::Single(function) => function.num_outputs(),
            Self::Multiple(functions) => functions.len(),
        }
    }

    /// Evaluate the shading function for a single sample.
    pub fn eval(&self, input: &[f32], output: &mut [f32]) -> Option<()> {
        match self {
            Self::Single(function) => function.eval(input, output),
            Self::Multiple(functions) => {
                if functions.len() != output.len() {
                    return None;
                }

                for (function, output) in functions.iter().zip(output.iter_mut()) {
                    function.eval(input, std::slice::from_mut(output))?;
                }

                Some(())
            }
        }
    }

    pub(crate) fn stitching_bounds(&self) -> Vec<f32> {
        let mut bounds = vec![];

        match self {
            Self::Single(function) => bounds.extend(function.stitching_bounds()),
            Self::Multiple(functions) => {
                for function in functions {
                    bounds.extend(function.stitching_bounds());
                }
            }
        }

        bounds.sort_by(f32::total_cmp);
        bounds.dedup_by(|a, b| (*a - *b).abs() <= f32::EPSILON);
        bounds
    }
}

/// A triangle of a triangle-mesh shading.
#[derive(Clone, Debug)]
pub struct Triangle {
    /// The vertices of the triangle.
    pub vertices: [TriangleVertex; 3],
}

/// A triangle vertex.
#[derive(Clone, Debug)]
pub struct TriangleVertex {
    /// The position of the vertex.
    pub point: Point,
    /// The color components of the vertex.
    pub colors: ColorComponents,
}

/// A patch of a patch-mesh shading in tensor-product form (Coons patches are converted).
#[derive(Clone, Debug)]
pub struct Patch {
    /// The control points, indexed by column (`u`) and then by row (`v`).
    pub control_points: [[Point; 4]; 4],
    /// The colors at the corners, indexed by `u` and then by `v`.
    pub colors: [[ColorComponents; 2]; 2],
}

fn read_function(dict: &Dict<'_>, color_space: &ColorSpace) -> Option<ShadingFunction> {
    if let Some(arr) = dict.get::<Array<'_>>(FUNCTION) {
        let arr = arr
            .iter::<Object<'_>>()
            .map(|o| Function::new(&o))
            .collect::<Option<Vec<_>>>()?;

        if arr.len() != color_space.num_components() as usize {
            return None;
        }

        if arr.iter().any(|f| f.num_outputs() != 1) {
            return None;
        }

        Some(ShadingFunction::Multiple(arr))
    } else if let Some(obj) = dict.get::<Object<'_>>(FUNCTION) {
        Some(ShadingFunction::Single(Function::new(&obj)?))
    } else {
        None
    }
}

struct MeshReader<'a> {
    reader: BitReader<'a>,
    bp_coord: u8,
    bp_comp: u8,
    bpf: u8,
    coord_max: f32,
    comp_max: f32,
    x_range: [f32; 2],
    y_range: [f32; 2],
    color_decode: &'a [f32],
    has_function: bool,
}

impl<'a> MeshReader<'a> {
    fn new(
        data: &'a [u8],
        bp_coord: u8,
        bp_comp: u8,
        bpf: u8,
        decode: &'a [f32],
        has_function: bool,
    ) -> Option<Self> {
        let ([x_min, x_max, y_min, y_max], color_decode) = decode.split_first_chunk::<4>()?;

        Some(Self {
            reader: BitReader::new(data),
            bp_coord,
            bp_comp,
            bpf,
            coord_max: 2.0_f32.powi(bp_coord as i32) - 1.0,
            comp_max: 2.0_f32.powi(bp_comp as i32) - 1.0,
            x_range: [*x_min, *x_max],
            y_range: [*y_min, *y_max],
            color_decode,
            has_function,
        })
    }

    fn flag(&mut self) -> Option<u32> {
        self.reader.read(self.bpf)
    }

    fn point(&mut self) -> Option<Point> {
        let x = self.coord(self.x_range)?;
        let y = self.coord(self.y_range)?;
        Some(Point::new(x as f64, y as f64))
    }

    fn colors(&mut self) -> Option<ColorComponents> {
        let mut colors = smallvec![];
        if self.has_function {
            let range = [*self.color_decode.first()?, *self.color_decode.get(1)?];
            colors.push(self.component(range)?);
        } else {
            for range in self.color_decode.as_chunks::<2>().0 {
                colors.push(self.component(*range)?);
            }
        }
        Some(colors)
    }

    fn triangle_vertex(&mut self) -> Option<TriangleVertex> {
        let point = self.point()?;
        let colors = self.colors()?;
        self.reader.align();

        Some(TriangleVertex { point, colors })
    }

    fn coord(&mut self, [min, max]: [f32; 2]) -> Option<f32> {
        let n = self.reader.read(self.bp_coord)?;
        Some(interpolate(n as f32, 0.0, self.coord_max, min, max))
    }

    fn component(&mut self, [min, max]: [f32; 2]) -> Option<f32> {
        let n = self.reader.read(self.bp_comp)?;
        Some(interpolate(n as f32, 0.0, self.comp_max, min, max))
    }
}

fn read_free_form_triangles(
    mut mesh: MeshReader<'_>,
) -> Option<(Vec<Triangle>, Option<kurbo::Rect>)> {
    let mut triangles = vec![];
    let mut bounds = None;
    let mut prev: Option<[TriangleVertex; 3]> = None;

    let mut read_vertex = |mesh: &mut MeshReader<'_>| {
        let flag = mesh.flag()?;
        let vertex = mesh.triangle_vertex()?;
        extend_bounds(
            &mut bounds,
            kurbo::Rect::from_points(vertex.point, vertex.point),
        );
        Some((flag, vertex))
    };

    while let Some((flag, vertex)) = read_vertex(&mut mesh) {
        let vertices = match (flag, prev.take()) {
            (0, _) => [vertex, read_vertex(&mut mesh)?.1, read_vertex(&mut mesh)?.1],
            (1, Some([_, b, c])) => [b, c, vertex],
            (2, Some([a, _, c])) => [a, c, vertex],
            (3.., Some(prev)) => prev,
            _ => return None,
        };

        let [p0, p1, p2] = &vertices;
        if !p0.point.nearly_same(p1.point) && !p1.point.nearly_same(p2.point) {
            triangles.push(Triangle {
                vertices: vertices.clone(),
            });
        }

        prev = Some(vertices);
    }

    Some((triangles, bounds))
}

fn read_lattice_triangles(
    mut mesh: MeshReader<'_>,
    vertices_per_row: u32,
) -> Option<(Vec<Triangle>, Option<kurbo::Rect>)> {
    if vertices_per_row < 2 {
        return None;
    }

    let mut rows = vec![];
    let mut bounds = None;

    'outer: loop {
        let mut row = vec![];

        for _ in 0..vertices_per_row {
            let Some(vertex) = mesh.triangle_vertex() else {
                break 'outer;
            };

            extend_bounds(
                &mut bounds,
                kurbo::Rect::from_points(vertex.point, vertex.point),
            );
            row.push(vertex);
        }

        rows.push(row);
    }

    let mut triangles = vec![];

    for pair in rows.windows(2) {
        let [top, bottom] = pair else {
            continue;
        };

        for (t, b) in top.windows(2).zip(bottom.windows(2)) {
            triangles.push(Triangle {
                vertices: [t[0].clone(), b[0].clone(), t[1].clone()],
            });

            triangles.push(Triangle {
                vertices: [b[1].clone(), b[0].clone(), t[1].clone()],
            });
        }
    }

    Some((triangles, bounds))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatchKind {
    Coons,
    TensorProduct,
}

const EDGE_POINTS: [[usize; 4]; 3] = [[3, 4, 5, 6], [6, 7, 8, 9], [9, 10, 11, 0]];
const EDGE_COLORS: [[usize; 2]; 3] = [[1, 2], [2, 3], [3, 0]];

fn read_patch_mesh(
    mut mesh: MeshReader<'_>,
    kind: PatchKind,
) -> Option<(Vec<Patch>, Option<kurbo::Rect>)> {
    let num_points = match kind {
        PatchKind::Coons => 12,
        PatchKind::TensorProduct => 16,
    };
    let mut bounds = None;
    let mut prev: Option<([Point; 16], [ColorComponents; 4])> = None;
    let mut patches = vec![];

    while let Some(flag) = mesh.flag() {
        let mut points = [Point::ZERO; 16];
        let mut colors: [ColorComponents; 4] = Default::default();

        let (first_point, first_color) = match flag {
            0 => (0, 0),
            1..=3 => {
                let (prev_points, prev_colors) = prev.as_ref()?;
                let edge = flag as usize - 1;

                for (point, i) in points.iter_mut().zip(EDGE_POINTS[edge]) {
                    *point = prev_points[i];
                }

                for (color, i) in colors.iter_mut().zip(EDGE_COLORS[edge]) {
                    *color = prev_colors[i].clone();
                }

                (4, 2)
            }
            _ => break,
        };

        for point in &mut points[first_point..num_points] {
            *point = mesh.point()?;
        }

        for color in &mut colors[first_color..] {
            *color = mesh.colors()?;
        }

        prev = Some((points, colors.clone()));

        let patch = patch_from_stream(&points, colors, kind);
        extend_bounds(
            &mut bounds,
            canvas::bounds(patch.control_points.as_flattened()),
        );
        patches.push(patch);
    }

    Some((patches, bounds))
}

const STREAM_ORDER: [[usize; 4]; 4] =
    [[0, 1, 2, 3], [11, 12, 13, 4], [10, 15, 14, 5], [9, 8, 7, 6]];
fn patch_from_stream(points: &[Point; 16], colors: [ColorComponents; 4], kind: PatchKind) -> Patch {
    let mut p = STREAM_ORDER.map(|column| column.map(|i| points[i]));

    if kind == PatchKind::Coons {
        let [p00, p01, p02, p03] = p[0].map(Point::to_vec2);
        let [p10, _, _, p13] = p[1].map(Point::to_vec2);
        let [p20, _, _, p23] = p[2].map(Point::to_vec2);
        let [p30, p31, p32, p33] = p[3].map(Point::to_vec2);

        p[1][1] = ((-4.0 * p00 + 6.0 * (p01 + p10) - 2.0 * (p03 + p30) + 3.0 * (p31 + p13) - p33)
            / 9.0)
            .to_point();
        p[1][2] = ((-4.0 * p03 + 6.0 * (p02 + p13) - 2.0 * (p00 + p33) + 3.0 * (p32 + p10) - p30)
            / 9.0)
            .to_point();
        p[2][1] = ((-4.0 * p30 + 6.0 * (p31 + p20) - 2.0 * (p33 + p00) + 3.0 * (p01 + p23) - p03)
            / 9.0)
            .to_point();
        p[2][2] = ((-4.0 * p33 + 6.0 * (p32 + p23) - 2.0 * (p30 + p03) + 3.0 * (p02 + p20) - p00)
            / 9.0)
            .to_point();
    }

    let [c0, c1, c2, c3] = colors;

    Patch {
        control_points: p,
        colors: [[c0, c1], [c3, c2]],
    }
}

fn extend_bounds(bounds: &mut Option<kurbo::Rect>, rect: kurbo::Rect) {
    *bounds = Some(bounds.map_or(rect, |bounds| bounds.union(rect)));
}

#[cfg(test)]
mod tests {
    use super::{MeshReader, read_lattice_triangles};

    const DECODE: [f32; 6] = [0.0, 100.0, 0.0, 100.0, 0.0, 1.0];

    fn mesh(data: &[u8]) -> MeshReader<'_> {
        MeshReader::new(data, 8, 8, 0, &DECODE, false).unwrap()
    }

    #[test]
    fn lattice_rejects_rows_of_fewer_than_two_vertices() {
        assert!(read_lattice_triangles(mesh(&[]), 0).is_none());
        assert!(read_lattice_triangles(mesh(&[0; 3]), 1).is_none());
    }
}
