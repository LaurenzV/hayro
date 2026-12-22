use crate::color::ColorSpace;
use crate::context::{Context, path_as_rect};
use crate::device::Device;
use crate::interpret::state::PaintTarget;
use crate::pattern::{Pattern, ShadingPattern};
use crate::shading::Shading;
use crate::util::{BezPathExt, Float32Ext, x_y_advances};
use crate::{DrawMode, FillRule, StrokeProps};
use hayro_syntax::object::{Name, dict_or_stream};
use hayro_syntax::page::Resources;
use kurbo::{Affine, BezPath, Cap, Join, PathEl, Point, Rect, Shape};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct CurrentPath {
    path: BezPath,
    sub_path_start: Point,
    last_point: Point,
    pending_clip: Option<FillRule>,
}

impl CurrentPath {
    pub(crate) fn bez_path(&self) -> &BezPath {
        &self.path
    }

    pub(crate) fn move_to(&mut self, p: Point) {
        self.last_point = p;
        self.sub_path_start = p;
        self.path.move_to(p);
    }

    pub(crate) fn line_to(&mut self, mut p: Point) {
        if self.path.elements().is_empty() {
            return;
        }

        let last_point = self.last_point;
        self.last_point = p;
        if last_point == p {
            // Add a small delta so that zero width lines can still have a round stroke.
            p.x += 0.0001;
        }

        self.path.line_to(p);
    }

    pub(crate) fn curve_to(&mut self, p1: Point, p2: Point, p3: Point) {
        if self.path.elements().is_empty() {
            return;
        }

        self.last_point = p3;
        self.path.curve_to(p1, p2, p3);
    }

    pub(crate) fn curve_v(&mut self, p2: Point, p3: Point) {
        self.curve_to(self.last_point, p2, p3);
    }

    pub(crate) fn curve_y(&mut self, p1: Point, p3: Point) {
        self.curve_to(p1, p3, p3);
    }

    pub(crate) fn rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let rect = Rect::new(x, y, x + width, y + height);
        self.path.extend(rect.path_elements(0.1));

        let p = Point::new(x, y);
        self.last_point = p;
        self.sub_path_start = p;
    }

    pub(crate) fn close(&mut self) {
        // Avoids artifacts (issue 157), though it causes odd lines in pdftc_900k_0907.
        if self.path.elements().last() != Some(&PathEl::ClosePath) && !self.path.is_empty() {
            self.path.close_path();
            self.last_point = self.sub_path_start;
        }
    }

    pub(crate) fn set_clip(&mut self, fill_rule: FillRule) {
        self.pending_clip = Some(fill_rule);
    }

    pub(crate) fn take_clip(&mut self) -> Option<FillRule> {
        self.pending_clip.take()
    }

    pub(crate) fn clear(&mut self) {
        self.path.truncate(0);
    }

    pub(crate) fn reset(&mut self) {
        self.clear();
        self.pending_clip = None;
    }
}

pub(crate) fn fill_path<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    fill_rule: FillRule,
) {
    fill_path_impl(context, device, fill_rule, None);
    end_path(context, device);
}

pub(crate) fn stroke_path<'a>(context: &mut Context<'a>, device: &mut impl Device<'a>) {
    stroke_path_impl(context, device);
    end_path(context, device);
}

pub(crate) fn fill_stroke_path<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    fill_rule: FillRule,
) {
    fill_path_impl(context, device, fill_rule, None);
    stroke_path_impl(context, device);
    end_path(context, device);
}

pub(crate) fn end_path<'a>(context: &mut Context<'a>, device: &mut impl Device<'a>) {
    if let Some(clip) = context.path.take_clip()
        && !context.path.bez_path().elements().is_empty()
    {
        let clip_path = context.ctm() * context.path.bez_path().clone();
        context.push_clip_path(clip_path, clip, device);
    }

    context.path.clear();
}

pub(crate) fn draw_shading<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    name: &Name<'_>,
) {
    if !context.ocg_state.is_visible() || context.is_uncolored {
        return;
    }

    let Some(mut shading) = resources.get_shading(name).and_then(|o| {
        let (dict, stream) = dict_or_stream(&o)?;
        Shading::new(dict, stream, &context.interpreter_cache.object_cache)
    }) else {
        return;
    };

    shading.background = None;

    let mut bbox = context.bbox();
    if let Some(bounds) = shading.mesh_bounds {
        // Snapped outwards so the sampled texture stays aligned with device pixels.
        let bounds = context.ctm().transform_rect_bbox(bounds);
        bbox = bbox.intersect(bounds.expand().inflate(1.0, 1.0));
    }

    let transfer_function = context.compositing().transfer_function.clone();

    context.save_state();
    context.push_root_transform();
    let paint = context.paint_mut(PaintTarget::Fill);
    paint.pattern = Some(Pattern::Shading(ShadingPattern {
        shading: Arc::new(shading),
        matrix: Affine::IDENTITY,
        opacity: 1.0,
        transfer_function,
    }));
    paint.color_space = ColorSpace::pattern();

    let inverted_bbox = context.ctm().inverse() * bbox.to_path(0.1);
    fill_path_impl(context, device, FillRule::NonZero, Some(&inverted_bbox));

    context.pop_root_transform();
    context.restore_state(device);
}

fn fill_path_impl<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    fill_rule: FillRule,
    path: Option<&BezPath>,
) {
    if !context.ocg_state.is_visible() {
        return;
    }

    let props = context.draw_props(PaintTarget::Fill);
    let path = path.unwrap_or(context.path.bez_path());

    // pdf.js issue 4260: Replace zero-sized paths with a small stroke instead.
    let bbox = path.fast_bounding_box();
    let (x_advance, y_advance) = x_y_advances(&props.transform);
    let zero_width = ((bbox.width() * x_advance.length()) as f32).is_nearly_zero();
    let zero_height = ((bbox.height() * y_advance.length()) as f32).is_nearly_zero();

    if zero_width || zero_height {
        let mut path = BezPath::new();
        path.move_to((bbox.x0, bbox.y0));
        path.line_to((bbox.x1, bbox.y1));

        let scale = x_advance.length().max(y_advance.length()) as f32;
        let stroke_props = StrokeProps {
            line_width: if scale > 0.0 { 1.0 / scale } else { 0.001 },
            line_join: Join::Bevel,
            line_cap: Cap::Butt,
            ..Default::default()
        };

        device.draw_path(&path, props, &DrawMode::Stroke(stroke_props));
    } else {
        let draw_mode = DrawMode::Fill(fill_rule);
        if let Some(rect) = path_as_rect(path) {
            device.draw_rect(&rect, props, &draw_mode);
        } else {
            device.draw_path(path, props, &draw_mode);
        }
    }
}

fn stroke_path_impl<'a>(context: &mut Context<'a>, device: &mut impl Device<'a>) {
    if !context.ocg_state.is_visible() {
        return;
    }

    let stroke_props = context.stroke_props().clone();
    let props = context.draw_props(PaintTarget::Stroke);

    let path = context.path.bez_path();
    let draw_mode = DrawMode::Stroke(stroke_props);

    if let Some(rect) = path_as_rect(path) {
        device.draw_rect(&rect, props, &draw_mode);
    } else {
        device.draw_path(path, props, &draw_mode);
    }
}
