//! PDF shadings.

pub mod encode;
pub mod gradient;
mod mesh_data;
pub(crate) mod raster;

use crate::CacheKey;
use crate::cache::Cache;
use crate::color::{ColorComponents, ColorSpace};
use crate::function::Function;
use crate::util::{Float32Ext, RectExt};
use hayro_syntax::object::Array;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Rect;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::{
    BACKGROUND, BBOX, BITS_PER_COMPONENT, BITS_PER_COORDINATE, BITS_PER_FLAG, COLORSPACE, COORDS,
    DECODE, DOMAIN, EXTEND, FUNCTION, MATRIX, SHADING_TYPE, VERTICES_PER_ROW,
};
use hayro_syntax::object::{Object, dict_or_stream};
use kurbo::{Affine, BezPath, Point, Shape};
use mesh_data::{
    MeshReader, PatchKind, read_free_form_triangles, read_lattice_triangles, read_patch_mesh,
};
use smallvec::SmallVec;
use std::sync::Arc;

/// A shading painted with the `sh` operator.
#[derive(Clone)]
pub struct Shading<'a> {
    object: Object<'a>,
    cache: Cache,
}

impl<'a> Shading<'a> {
    /// Return the shading dictionary or stream.
    pub fn raw(&self) -> &Object<'a> {
        &self.object
    }

    /// Parse the shading.
    pub fn data(&self) -> Option<ShadingData> {
        let (dict, stream) = dict_or_stream(&self.object)?;

        ShadingData::new(dict, stream, &self.cache)
    }

    pub(crate) fn new(object: Object<'a>, cache: &Cache) -> Self {
        Self {
            object,
            cache: cache.clone(),
        }
    }
}

/// A parsed PDF shading.
#[derive(Clone, Debug)]
pub struct ShadingData {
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

impl ShadingData {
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
                let (geometry, invalid) = if shading_num == 2 {
                    let read = dict.get::<[f32; 4]>(COORDS)?;
                    let invalid = (read[0] - read[2]).is_nearly_zero()
                        && (read[1] - read[3]).is_nearly_zero();
                    (RadialAxialGeometry::Axial(read), invalid)
                } else {
                    let read = dict.get::<[f32; 6]>(COORDS)?;
                    let invalid = (read[0] - read[3]).is_nearly_zero()
                        && (read[1] - read[4]).is_nearly_zero()
                        && (read[2] - read[5]).is_nearly_zero();
                    (RadialAxialGeometry::Radial(read), invalid)
                };

                let shading_type = if invalid {
                    ShadingType::Dummy
                } else {
                    ShadingType::RadialAxial {
                        domain,
                        function,
                        extend,
                        geometry,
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

impl CacheKey for ShadingData {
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
        /// The coordinates of the shading.
        geometry: RadialAxialGeometry,
        /// The domain of the shading.
        domain: [f32; 2],
        /// The function forming the basis of the shading.
        function: ShadingFunction,
        /// The extends in the left/right direction of the shading.
        extend: [bool; 2],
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

/// The coordinates of an axial or radial shading.
#[derive(Debug, Clone, Copy)]
pub enum RadialAxialGeometry {
    /// `x0 y0 x1 y1` of an axial shading.
    Axial([f32; 4]),
    /// `x0 y0 r0 x1 y1 r1` of a radial shading.
    Radial([f32; 6]),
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

pub(crate) fn lerp_color(c0: [f32; 4], c1: [f32; 4], t: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| c0[i] + (c1[i] - c0[i]) * t)
}

pub(crate) fn color_error(c0: [f32; 4], c1: [f32; 4]) -> f32 {
    c0.iter()
        .zip(c1)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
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
