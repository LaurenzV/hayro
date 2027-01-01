use crate::shading::ShadingFunction;
use crate::shading::encode::EncodedShadingPattern;
use crate::shading::raster::canvas::Canvas;
use kurbo::{Affine, Point, Rect};

pub(crate) fn draw_function(
    canvas: &mut Canvas,
    domain: Rect,
    function: &ShadingFunction,
    transform: Affine,
    pattern: &EncodedShadingPattern,
) {
    let area = transform
        .transform_rect_bbox(domain)
        .intersect(canvas.bounds());

    if area.width() <= 0.0 || area.height() <= 0.0 {
        return;
    }

    let inverse = transform.inverse();
    let columns = area.x0.floor() as usize..area.x1.ceil() as usize;
    let rows = area.y0.floor() as usize..area.y1.ceil() as usize;

    for row in rows {
        for column in columns.clone() {
            let point = inverse * Point::new(column as f64 + 0.5, row as f64 + 0.5);

            if domain.contains(point) {
                canvas.pixels[row * canvas.width + column] =
                    pattern.eval(function, &[point.x as f32, point.y as f32]);
            }
        }
    }
}
