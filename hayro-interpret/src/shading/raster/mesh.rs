use crate::color::ColorComponents;
use crate::function::MAX_COMPONENTS;
use crate::shading::encode::EncodedShadingPattern;
use crate::shading::gradient::{ColorLut, function_lut};
use crate::shading::raster::canvas::{Canvas, bounds};
use crate::shading::{Patch, ShadingFunction, ShadingType, Triangle};
use kurbo::{Affine, Point, Rect};

pub(crate) fn draw_mesh(
    canvas: &mut Canvas,
    shading_type: &ShadingType,
    transform: Affine,
    pattern: &EncodedShadingPattern,
) {
    match shading_type {
        ShadingType::TriangleMesh {
            triangles,
            function,
        } => {
            let triangles = triangles
                .iter()
                .map(|triangle| CanvasTriangle::new(triangle, transform))
                .collect::<Vec<_>>();

            if let Some(function) = function {
                let corner_colors = triangles.iter().flat_map(|t| t.colors);
                let colors = Parameter::new(function, corner_colors, pattern);
                draw_triangles(canvas, &triangles, 0, &colors);
            } else {
                let colors = Direct { pattern };
                let depth = if colors.is_linear() {
                    0
                } else {
                    let pieces = triangles.iter().map(|t| (t.extent(), t.bounds()));
                    mesh_depth(canvas.bounds(), pieces)
                };

                draw_triangles(canvas, &triangles, depth, &colors);
            }
        }
        ShadingType::PatchMesh { patches, function } => {
            let patches = patches
                .iter()
                .map(|patch| CanvasPatch::new(patch, transform))
                .collect::<Vec<_>>();
            let pieces = patches.iter().map(|p| (p.extent(), p.bounds()));
            let depth = mesh_depth(canvas.bounds(), pieces);

            if let Some(function) = function {
                let corner_colors = patches.iter().flat_map(|p| p.colors.as_flattened());
                let colors = Parameter::new(function, corner_colors, pattern);
                draw_patches(canvas, &patches, depth, &colors);
            } else {
                draw_patches(canvas, &patches, depth, &Direct { pattern });
            }
        }
        _ => {}
    }
}

const MESH_SEGMENT: f64 = 8.0;
const MAX_DEPTH: u32 = 10;
const MAX_PIECES: f64 = (1 << 20) as f64;

fn mesh_depth(canvas: Rect, pieces: impl Iterator<Item = (f64, Rect)>) -> u32 {
    let mut max_extent: f64 = 0.0;
    let mut visible_area = 0.0;

    for (extent, bounds) in pieces {
        if !bounds.overlaps(canvas) {
            continue;
        }

        let area = bounds.area();
        max_extent = max_extent.max(extent);
        visible_area += if area > 0.0 {
            bounds.intersect(canvas).area() / area
        } else {
            1.0
        };
    }

    let mut depth = (max_extent / MESH_SEGMENT)
        .log2()
        .ceil()
        .clamp(0.0, MAX_DEPTH as f64) as u32;

    while depth > 0 && visible_area * 4.0_f64.powi(depth as i32) > MAX_PIECES {
        depth -= 1;
    }

    depth
}

trait MeshColors<const N: usize> {
    fn values(&self, components: &[f32]) -> [f32; N];
    fn shade(&self, values: &[f32; N]) -> [f32; 4];
}

struct Parameter {
    lut: ColorLut,
    t0: f32,
    scale: f32,
}

impl Parameter {
    fn new<'a>(
        function: &ShadingFunction,
        colors: impl Iterator<Item = &'a ColorComponents>,
        pattern: &EncodedShadingPattern,
    ) -> Self {
        let (t0, t1) = colors
            .filter_map(|c| c.first().copied())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), t| {
                (lo.min(t), hi.max(t))
            });
        let (t0, t1) = if t0 <= t1 { (t0, t1) } else { (0.0, 0.0) };

        Self {
            lut: function_lut(function, [t0, t1], pattern),
            t0,
            scale: if t1 > t0 { 1.0 / (t1 - t0) } else { 0.0 },
        }
    }
}

impl MeshColors<1> for Parameter {
    fn values(&self, components: &[f32]) -> [f32; 1] {
        [(components.first().copied().unwrap_or(0.0) - self.t0) * self.scale]
    }

    fn shade(&self, values: &[f32; 1]) -> [f32; 4] {
        self.lut.get(values[0])
    }
}

struct Direct<'a> {
    pattern: &'a EncodedShadingPattern,
}

impl Direct<'_> {
    fn is_linear(&self) -> bool {
        self.pattern.color_space.is_device_gray_or_rgb() && self.pattern.transfer_function.is_none()
    }
}

impl MeshColors<4> for Direct<'_> {
    fn values(&self, components: &[f32]) -> [f32; 4] {
        self.pattern.convert(components)
    }

    fn shade(&self, values: &[f32; 4]) -> [f32; 4] {
        *values
    }
}

fn mix<'a, const K: usize>(
    colors: [&ColorComponents; K],
    weights: [f32; K],
    out: &'a mut [f32; MAX_COMPONENTS],
) -> &'a [f32] {
    let len = colors
        .iter()
        .map(|c| c.len())
        .min()
        .unwrap_or(0)
        .min(MAX_COMPONENTS);

    for (i, out) in out[..len].iter_mut().enumerate() {
        *out = colors
            .iter()
            .zip(weights)
            .map(|(color, weight)| color[i] * weight)
            .sum();
    }

    &out[..len]
}

struct CanvasTriangle<'a> {
    points: [Point; 3],
    colors: [&'a ColorComponents; 3],
}

impl<'a> CanvasTriangle<'a> {
    fn new(triangle: &'a Triangle, transform: Affine) -> Self {
        Self {
            points: triangle.vertices.each_ref().map(|v| transform * v.point),
            colors: triangle.vertices.each_ref().map(|v| &v.colors),
        }
    }

    fn extent(&self) -> f64 {
        let [a, b, c] = self.points;
        (a - b).hypot().max((b - c).hypot()).max((c - a).hypot())
    }

    fn bounds(&self) -> Rect {
        bounds(&self.points)
    }
}

fn draw_triangles<const N: usize>(
    canvas: &mut Canvas,
    triangles: &[CanvasTriangle<'_>],
    depth: u32,
    colors: &impl MeshColors<N>,
) {
    const CORNERS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    for triangle in triangles {
        draw_triangle_piece(canvas, triangle, triangle.points, CORNERS, depth, colors);
    }
}

fn draw_triangle_piece<const N: usize>(
    canvas: &mut Canvas,
    triangle: &CanvasTriangle<'_>,
    points: [Point; 3],
    weights: [[f32; 3]; 3],
    depth: u32,
    colors: &impl MeshColors<N>,
) {
    if !canvas.is_visible(&points) {
        return;
    }

    if depth == 0 {
        let mut buffer = [0.0; MAX_COMPONENTS];
        let values = weights.map(|w| colors.values(mix(triangle.colors, w, &mut buffer)));
        canvas.fill_triangle(points, values, &|v| colors.shade(v));

        return;
    }

    let [p0, p1, p2] = points;
    let [w0, w1, w2] = weights;
    let (m01, m12, m20) = (p0.midpoint(p1), p1.midpoint(p2), p2.midpoint(p0));
    let mid = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|i| 0.5 * (a[i] + b[i]));
    let (n01, n12, n20) = (mid(w0, w1), mid(w1, w2), mid(w2, w0));

    for (points, weights) in [
        ([p0, m01, m20], [w0, n01, n20]),
        ([m01, p1, m12], [n01, w1, n12]),
        ([m20, m12, p2], [n20, n12, w2]),
        ([m01, m12, m20], [n01, n12, n20]),
    ] {
        draw_triangle_piece(canvas, triangle, points, weights, depth - 1, colors);
    }
}

struct CanvasPatch<'a> {
    points: [[Point; 4]; 4],
    colors: &'a [[ColorComponents; 2]; 2],
}

impl<'a> CanvasPatch<'a> {
    fn new(patch: &'a Patch, transform: Affine) -> Self {
        Self {
            points: patch
                .control_points
                .map(|column| column.map(|p| transform * p)),
            colors: &patch.colors,
        }
    }

    fn extent(&self) -> f64 {
        let length = |points: [Point; 4]| points.windows(2).map(|w| (w[1] - w[0]).hypot()).sum();
        let columns = self.points.map(length);
        let rows = [0, 1, 2, 3].map(|j| length(self.points.map(|column| column[j])));

        columns.into_iter().chain(rows).fold(0.0, f64::max)
    }

    fn bounds(&self) -> Rect {
        bounds(self.points.as_flattened())
    }

    fn components<'b>(&self, u: f32, v: f32, out: &'b mut [f32; MAX_COMPONENTS]) -> &'b [f32] {
        let [[c00, c01], [c10, c11]] = self.colors;
        let weights = [(1.0 - u) * (1.0 - v), (1.0 - u) * v, u * (1.0 - v), u * v];

        mix([c00, c01, c10, c11], weights, out)
    }
}

fn draw_patches<const N: usize>(
    canvas: &mut Canvas,
    patches: &[CanvasPatch<'_>],
    depth: u32,
    colors: &impl MeshColors<N>,
) {
    let segments = 1 << depth;
    for patch in patches {
        draw_patch_rows(
            canvas,
            patch,
            patch.points,
            [0., 1.],
            segments,
            segments,
            colors,
        );
    }
}

fn draw_patch_rows<const N: usize>(
    canvas: &mut Canvas,
    patch: &CanvasPatch<'_>,
    points: [[Point; 4]; 4],
    v: [f32; 2],
    rows: usize,
    cols: usize,
    colors: &impl MeshColors<N>,
) {
    if !canvas.is_visible(points.as_flattened()) {
        return;
    }
    if rows > 1 {
        let split = points.map(split_cubic);
        let [lo, hi] = v;
        let mid = (lo + hi) * 0.5;
        for (points, v) in [
            (split.map(|p| p.0), [lo, mid]),
            (split.map(|p| p.1), [mid, hi]),
        ] {
            draw_patch_rows(canvas, patch, points, v, rows / 2, cols, colors);
        }
        return;
    }

    let edges = [0, 3].map(|j| points.map(|p| p[j]));
    let mut buffer = [0.; MAX_COMPONENTS];
    let mut column = |i: usize| {
        let u = i as f32 / cols as f32;
        v.map(|v| colors.values(patch.components(u, v, &mut buffer)))
    };
    let mut previous = None;
    let shade = |v: &[f32; N]| colors.shade(v);
    draw_patch_strip(canvas, edges, 0, cols, &mut |canvas, i, [a, b], [c, d]| {
        let [ca, cc] = match previous {
            Some((last, colors)) if last == i => colors,
            _ => column(i),
        };
        let [cb, cd] = column(i + 1);
        previous = Some((i + 1, [cb, cd]));
        canvas.fill_triangle([a, b, c], [ca, cb, cc], &shade);
        canvas.fill_triangle([b, d, c], [cb, cd, cc], &shade);
    });
}

fn draw_patch_strip(
    canvas: &mut Canvas,
    edges: [[Point; 4]; 2],
    start: usize,
    width: usize,
    draw: &mut impl FnMut(&mut Canvas, usize, [Point; 2], [Point; 2]),
) {
    if !canvas.is_visible(edges.as_flattened()) {
        return;
    }
    let [top, bottom] = edges;
    if width == 1 {
        return draw(canvas, start, [top[0], top[3]], [bottom[0], bottom[3]]);
    }
    let (a, b) = split_cubic(top);
    let (c, d) = split_cubic(bottom);
    let half = width / 2;
    draw_patch_strip(canvas, [a, c], start, half, draw);
    draw_patch_strip(canvas, [b, d], start + half, half, draw);
}

fn split_cubic([p0, p1, p2, p3]: [Point; 4]) -> ([Point; 4], [Point; 4]) {
    let (p01, p12, p23) = (p0.midpoint(p1), p1.midpoint(p2), p2.midpoint(p3));
    let (p012, p123) = (p01.midpoint(p12), p12.midpoint(p23));
    let p0123 = p012.midpoint(p123);

    ([p0, p01, p012, p0123], [p0123, p123, p23, p3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{AlphaColor, ColorSpace};
    use crate::shading::encode::{EncodedMeshShading, EncodedShadingType};
    use smallvec::smallvec;

    #[test]
    fn folded_patch_recomputes_colors_after_skipped_columns() {
        let patch = Patch {
            control_points: [0., 16., 16., 0.].map(|x| [0., 1., 2., 3.].map(|y| Point::new(x, y))),
            colors: [0., 1.].map(|gray| [smallvec![gray], smallvec![gray]]),
        };
        let pattern = EncodedShadingPattern {
            base_transform: Affine::IDENTITY,
            color_space: ColorSpace::device_gray(),
            background_color: AlphaColor::TRANSPARENT,
            shading_type: EncodedShadingType::Mesh(EncodedMeshShading {
                shading_type: ShadingType::PatchMesh {
                    patches: vec![patch],
                    function: None,
                }
                .into(),
            }),
            opacity: 1.,
            transfer_function: None,
        };
        let texture = pattern.render_texture(Rect::new(4., 0., 5., 1.), 1.);
        assert_eq!(texture.data, [223, 223, 223, 255]);
    }
}
