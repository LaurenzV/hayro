use crate::Renderer;
use hayro_interpret::color::Color;
use hayro_interpret::encode::{EncodedShadingPattern, EncodedShadingType, texture_dimensions};
use hayro_interpret::gradient::{SvgGradient, SvgGradientKind};
use hayro_interpret::pattern::{Pattern, ShadingPattern};
use hayro_interpret::util::x_y_advances;
use hayro_interpret::{FillRule, Paint};
use kurbo::{Affine, BezPath, Rect};
use std::sync::Arc;
use vello_cpu::color::{AlphaColor, DynamicColor, Srgb};
use vello_cpu::peniko::{ColorStop, Gradient, ImageQuality, ImageSampler};
use vello_cpu::{Image, ImageSource, PaintType, PixelMetadata, Pixmap, peniko};

impl Renderer<'_> {
    pub(super) fn with_paint(
        &mut self,
        paint: &Paint<'_>,
        path_bbox: impl Fn() -> Rect,
        is_stroke: bool,
        draw: impl FnOnce(&mut Self),
    ) {
        let clip_path = self.set_paint(paint, path_bbox, is_stroke);
        if let Some(clip_path) = &clip_path {
            self.push_clip_path_inner(clip_path, FillRule::NonZero);
        }

        draw(self);

        if clip_path.is_some() {
            self.ctx.pop_clip();
        }
    }

    fn set_paint(
        &mut self,
        paint: &Paint<'_>,
        path_bbox: impl Fn() -> Rect,
        is_stroke: bool,
    ) -> Option<BezPath> {
        match paint {
            Paint::Color(color) => {
                self.ctx.set_paint_transform(Affine::IDENTITY);
                self.ctx.set_paint(convert_color(color));
                None
            }
            Paint::Pattern(pattern) => self.set_pattern_paint(pattern, path_bbox(), is_stroke),
        }
    }

    fn set_pattern_paint(
        &mut self,
        pattern: &Pattern<'_>,
        path_bbox: Rect,
        is_stroke: bool,
    ) -> Option<BezPath> {
        let path_transform = *self.ctx.transform();
        let area = self.pattern_area(path_transform.transform_rect_bbox(path_bbox), is_stroke);
        let (paint, transform, clip_path) = match pattern {
            Pattern::Shading(s) => {
                let (paint, transform) = shading_paint(s, area);
                (paint, transform, s.shading.clip_path.clone())
            }
            Pattern::Tiling(t) => {
                let (image, transform) = self.tiling_paint(t, area);
                (PaintType::Image(image), transform, None)
            }
        };

        self.ctx
            .set_paint_transform(path_transform.inverse() * transform);
        self.ctx.set_paint(paint);

        clip_path
    }

    fn pattern_area(&self, bbox: Rect, is_stroke: bool) -> Rect {
        let bbox = if is_stroke {
            let (a1, a2) = x_y_advances(self.ctx.transform());
            let factor = a1.length().max(a2.length()) * self.ctx.stroke().width;
            bbox.inflate(factor, factor)
        } else {
            bbox
        };

        bbox.intersect(Rect::new(
            0.0,
            0.0,
            self.ctx.width() as f64,
            self.ctx.height() as f64,
        ))
    }
}

pub(crate) fn convert_color(color: &Color) -> AlphaColor<Srgb> {
    let [r, g, b, a] = color.to_rgba().to_rgba8();
    AlphaColor::from_rgba8(r, g, b, a)
}

fn shading_paint(s: &ShadingPattern, area: Rect) -> (PaintType, Affine) {
    const NATIVE_GRADIENT_TOLERANCE: f32 = 0.01;

    let encoded = s.encode();

    if let EncodedShadingType::RadialAxial(gradient) = &encoded.shading_type
        && let Some(native) = gradient.as_svg_gradient(&encoded, NATIVE_GRADIENT_TOLERANCE)
    {
        (
            PaintType::Gradient(convert_gradient(&native)),
            native.transform,
        )
    } else {
        let (image, transform) = shading_texture(&encoded, area);
        (PaintType::Image(image), transform)
    }
}

fn convert_gradient(native: &SvgGradient) -> Gradient {
    let stops = native
        .stops
        .iter()
        .map(|stop| ColorStop {
            offset: stop.offset,
            color: DynamicColor::from_alpha_color(AlphaColor::<Srgb>::new(stop.color)),
        })
        .collect::<Vec<_>>();

    match native.kind {
        SvgGradientKind::Linear { start, end } => Gradient::new_linear(start, end),
        SvgGradientKind::Radial {
            start_center,
            start_radius,
            end_center,
            end_radius,
        } => Gradient::new_two_point_radial(start_center, start_radius, end_center, end_radius),
    }
    .with_extend(peniko::Extend::Pad)
    .with_stops(stops.as_slice())
}

fn shading_texture(encoded: &EncodedShadingPattern, area: Rect) -> (Image, Affine) {
    let bbox = area.expand();
    let (width, height) = texture_dimensions(bbox, 1.0);
    let mut image = Vec::with_capacity(width as usize * height as usize);
    let mut may_have_transparency = false;
    let (width, height, transform) = encoded.sample_texture(bbox, 1.0, |sample| {
        let pixel = AlphaColor::<Srgb>::new(sample).premultiply().to_rgba8();
        may_have_transparency |= pixel.a != 255;
        image.push(pixel);
    });

    let pixmap = Pixmap::from_parts(
        bytemuck::cast_vec(image),
        width as u16,
        height as u16,
        PixelMetadata {
            may_have_transparency,
            ..Default::default()
        },
    );

    let image = Image {
        image: ImageSource::Pixmap(Arc::new(pixmap)),
        sampler: ImageSampler {
            x_extend: peniko::Extend::Pad,
            y_extend: peniko::Extend::Pad,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };

    (image, transform)
}
