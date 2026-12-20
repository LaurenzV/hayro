use crate::color::ColorComponents;
use crate::function::interpolate;
use crate::shading::raster::canvas;
use crate::shading::{Patch, Triangle, TriangleVertex};
use crate::util::Float32Ext;
use hayro_syntax::bit_reader::BitReader;
use kurbo::Point;
use smallvec::smallvec;

pub(crate) struct MeshReader<'a> {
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
    pub(crate) fn new(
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

pub(crate) fn read_free_form_triangles(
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
        if !nearly_same(p0.point, p1.point) && !nearly_same(p1.point, p2.point) {
            triangles.push(Triangle {
                vertices: vertices.clone(),
            });
        }

        prev = Some(vertices);
    }

    Some((triangles, bounds))
}

pub(crate) fn read_lattice_triangles(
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
pub(crate) enum PatchKind {
    Coons,
    TensorProduct,
}

pub(crate) fn read_patch_mesh(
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

const EDGE_POINTS: [[usize; 4]; 3] = [[3, 4, 5, 6], [6, 7, 8, 9], [9, 10, 11, 0]];
const EDGE_COLORS: [[usize; 2]; 3] = [[1, 2], [2, 3], [3, 0]];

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

fn nearly_same(a: Point, b: Point) -> bool {
    (a.x as f32).is_nearly_equal(b.x as f32) && (a.y as f32).is_nearly_equal(b.y as f32)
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
