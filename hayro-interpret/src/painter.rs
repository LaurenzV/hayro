use crate::color::Color;
use crate::device::{ClipPath, Content, Cx, Descend, Device, PathOp};
use crate::font::{Glyph, GlyphRun, RunGlyph};
use crate::interpret::state::PaintTarget;
use crate::pattern::{Pattern, ShadingPattern};
use crate::util::{BezPathExt, Float32Ext, Float64Ext, x_y_advances};
use crate::{
    BlendMode, CacheKey, FillRule, Image, Paint, Shading, ShownText, SoftMask, StrokeProps,
};
use bitflags::bitflags;
use hayro_cmap::WritingMode;
use hayro_syntax::object::dict::keys::F;
use kurbo::{Affine, BezPath, Cap, Join, PathEl, Rect, Shape};

/// A renderer of painted objects, driven by a [`RenderDevice`].
pub trait Painter<'a> {
    /// Draw a path.
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode);
    /// Draw a rectangle directly, without going through the general path pipeline.
    fn draw_rect(&mut self, rect: &Rect, props: DrawProps<'a>, draw_mode: &DrawMode) {
        self.draw_path(&rect.to_path(0.1), props, draw_mode);
    }
    /// Draw a run of positioned glyphs.
    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    );
    /// Draw an image. Stencil masks are painted with the paint of `props`.
    fn draw_image(&mut self, image: &Image<'_>, props: DrawProps<'a>);
    /// Push a new clip path to the clip stack.
    fn push_clip_path(&mut self, path: &BezPath, fill_rule: FillRule);
    /// Push a rectangular clip to the clip stack.
    fn push_clip_rect(&mut self, rect: &Rect) {
        self.push_clip_path(&rect.to_path(0.1), FillRule::NonZero);
    }
    /// Pop the last clip path or clip rectangle from the clip stack.
    fn pop_clip(&mut self);
    /// Push a new transparency group to the blend stack.
    fn push_transparency_group(&mut self, group: TransparencyGroup<'a>);
    /// Pop the last transparency group from the blend stack.
    fn pop_transparency_group(&mut self);
}

impl<'a, P: Painter<'a> + ?Sized> Painter<'a> for &mut P {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        (**self).draw_path(path, props, draw_mode);
    }

    fn draw_rect(&mut self, rect: &Rect, props: DrawProps<'a>, draw_mode: &DrawMode) {
        (**self).draw_rect(rect, props, draw_mode);
    }

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        (**self).draw_glyph_run(glyph_run, props, draw_mode);
    }

    fn draw_image(&mut self, image: &Image<'_>, props: DrawProps<'a>) {
        (**self).draw_image(image, props);
    }

    fn push_clip_path(&mut self, path: &BezPath, fill_rule: FillRule) {
        (**self).push_clip_path(path, fill_rule);
    }

    fn push_clip_rect(&mut self, rect: &Rect) {
        (**self).push_clip_rect(rect);
    }

    fn pop_clip(&mut self) {
        (**self).pop_clip();
    }

    fn push_transparency_group(&mut self, group: TransparencyGroup<'a>) {
        (**self).push_transparency_group(group);
    }

    fn pop_transparency_group(&mut self) {
        (**self).pop_transparency_group();
    }
}

/// Properties for a painted drawing operation.
#[derive(Clone)]
pub struct DrawProps<'a> {
    /// The transform.
    pub transform: Affine,
    /// The paint.
    pub paint: Paint<'a>,
    /// The soft mask.
    pub soft_mask: Option<Mask<'a>>,
    /// The blend mode.
    pub blend_mode: BlendMode,
}

/// Where nested content, such as a soft mask or a Type 3 glyph, is painted.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// The transform from the initial space of the page or pattern cell to the output space.
    pub base_transform: Affine,
    /// The visible area in output space.
    pub viewport: Rect,
}

impl Placement {
    /// Create a [`RenderDevice`] that paints into `painter` with this placement.
    pub fn device<P>(self, painter: P) -> RenderDevice<P> {
        RenderDevice::new(painter, self.base_transform, self.viewport)
    }
}

impl CacheKey for Placement {
    fn cache_key(&self) -> u128 {
        (self.base_transform.cache_key(), self.viewport.cache_key()).cache_key()
    }
}

/// A soft mask and the placement it is painted with.
#[derive(Clone, Debug)]
pub struct Mask<'a> {
    /// The soft mask.
    pub soft_mask: SoftMask<'a>,
    /// The placement of the soft mask.
    pub placement: Placement,
}

impl<'a> Mask<'a> {
    /// Interpret the transparency group of the mask into `painter`.
    pub fn interpret(&self, painter: impl Painter<'a>) {
        self.soft_mask
            .interpret(&mut self.placement.device(painter));
    }
}

impl CacheKey for Mask<'_> {
    fn cache_key(&self) -> u128 {
        (self.soft_mask.cache_key(), self.placement.cache_key()).cache_key()
    }
}

/// The draw mode.
#[derive(Clone, Debug)]
pub enum DrawMode {
    /// Draw using a fill.
    Fill(FillRule),
    /// Draw using a stroke.
    Stroke(StrokeProps),
}

/// The properties of a transparency group.
#[derive(Clone)]
pub struct TransparencyGroup<'a> {
    /// The opacity of the group.
    pub opacity: f32,
    /// The soft mask of the group.
    pub soft_mask: Option<Mask<'a>>,
    /// The blend mode used to composite the group.
    pub blend_mode: BlendMode,
    /// Whether the group is isolated.
    pub isolated: bool,
    /// Whether the group is a knockout group.
    pub knockout: bool,
}

bitflags! {
    /// The parts of a page that should be rendered.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct RenderContent: u8 {
        /// The content stream of the page.
        const PAGE = 1 << 0;
        /// The annotations of the page.
        const ANNOTATIONS = 1 << 1;
    }
}

/// A device that renders the visible content into a [`Painter`].
pub struct RenderDevice<P> {
    painter: P,
    base_transform: Affine,
    bboxes: Vec<Rect>,
    clips: Vec<bool>,
    frames: Vec<Frame>,
    content: RenderContent,
}

impl<P> RenderDevice<P> {
    /// Create a render device that maps page space to output space with `base_transform`.
    pub fn new(painter: P, base_transform: Affine, viewport: Rect) -> Self {
        Self {
            painter,
            base_transform,
            bboxes: vec![viewport],
            clips: Vec::new(),
            frames: Vec::new(),
            content: RenderContent::all(),
        }
    }

    /// Only render the given parts of a page.
    pub fn with_content(mut self, content: RenderContent) -> Self {
        self.content = content;
        self
    }

    /// Return the painter.
    pub fn into_painter(self) -> P {
        self.painter
    }

    fn placement(&self) -> Placement {
        Placement {
            base_transform: self.base_transform,
            viewport: self.bbox(),
        }
    }

    fn mask<'a>(&self, soft_mask: Option<&SoftMask<'a>>) -> Option<Mask<'a>> {
        soft_mask.map(|soft_mask| Mask {
            soft_mask: soft_mask.clone(),
            // The clip at the time the mask was set, so that later clips can share the mask.
            placement: Placement {
                base_transform: self.base_transform,
                viewport: self.bbox_at(soft_mask.clip_depth()),
            },
        })
    }

    fn bbox(&self) -> Rect {
        self.bboxes
            .last()
            .copied()
            .unwrap_or_else(|| Rect::new(0.0, 0.0, 1.0, 1.0))
    }

    fn bbox_at(&self, clip_depth: usize) -> Rect {
        let num_real_clips = self
            .clips
            .iter()
            .take(clip_depth)
            .filter(|is_real| **is_real)
            .count();

        self.bboxes[num_real_clips]
    }

    fn push_bbox(&mut self, bbox: Rect) {
        let new = self.bbox().intersect(bbox);
        self.bboxes.push(new);
    }

    fn draw_props<'a>(&self, cx: &Cx<'_, 'a>, target: PaintTarget) -> DrawProps<'a> {
        let state = cx.state();

        DrawProps {
            transform: self.base_transform * state.ctm(),
            paint: self.paint(cx, state.paint(target)),
            soft_mask: self.mask(state.soft_mask()),
            blend_mode: state.blend_mode(),
        }
    }

    fn paint<'a>(&self, cx: &Cx<'_, 'a>, paint: Paint<'a>) -> Paint<'a> {
        let transfer_function = cx.state().transfer_function();

        match paint {
            Paint::Pattern(mut pattern) => {
                if let Some(tf) = transfer_function {
                    pattern.set_transfer_function(tf.clone());
                }

                pattern.pre_concat_transform(self.base_transform);
                Paint::Pattern(pattern)
            }
            Paint::Color(color) => match transfer_function {
                Some(tf) => Paint::Color(Color::from_rgba(tf.apply(&color.to_rgba()))),
                None => Paint::Color(color),
            },
        }
    }
}

impl<'a, P: Painter<'a>> RenderDevice<P> {
    fn fill_path(&mut self, path: &BezPath, fill_rule: FillRule, props: DrawProps<'a>) {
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

            self.painter
                .draw_path(&path, props, &DrawMode::Stroke(stroke_props));
        } else {
            self.draw_path(path, props, &DrawMode::Fill(fill_rule));
        }
    }

    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        match path_as_rect(path) {
            Some(rect) => self.painter.draw_rect(&rect, props, draw_mode),
            None => self.painter.draw_path(path, props, draw_mode),
        }
    }
}

impl<'a, P: Painter<'a>> Device<'a> for RenderDevice<P> {
    fn begin_content(&mut self, content: &Content<'_, 'a>, cx: &Cx<'_, 'a>) -> Descend {
        let mut frame = Frame::default();

        match content {
            Content::Page(_) => {
                if !self.content.contains(RenderContent::PAGE) {
                    return Descend::Skip;
                }
            }
            Content::Annotation(annotation) => {
                let flags = annotation.raw().get::<u32>(F).unwrap_or(0);

                if !self.content.contains(RenderContent::ANNOTATIONS)
                    || flags & (ANNOTATION_HIDDEN | ANNOTATION_NO_VIEW) != 0
                {
                    return Descend::Skip;
                }
            }
            Content::Form(form) => {
                if !cx.is_visible() {
                    return Descend::Skip;
                }

                let state = cx.state();

                if let Some(group) = form.group()
                    && !cx.is_shape_glyph()
                {
                    self.painter.push_transparency_group(TransparencyGroup {
                        opacity: state.fill().alpha(),
                        soft_mask: self.mask(state.soft_mask()),
                        blend_mode: state.blend_mode(),
                        isolated: group.isolated(),
                        knockout: group.knockout(),
                    });
                    frame.group = true;
                }

                let path = self.base_transform * state.ctm() * form.bbox().to_path(0.1);
                self.painter.push_clip_path(&path, FillRule::NonZero);
                frame.clip = true;
            }
            Content::TilingPattern(pattern) => {
                let path = self.base_transform * pattern.bbox().to_path(0.1);
                self.painter.push_clip_path(&path, FillRule::NonZero);
                frame.clip = true;
            }
            Content::Type3Glyph(_) | Content::SoftMask(_) => {}
        }

        self.frames.push(frame);

        Descend::Yes
    }

    fn end_content(&mut self, _: &Cx<'_, 'a>) {
        let Some(frame) = self.frames.pop() else {
            return;
        };

        if frame.clip {
            self.painter.pop_clip();
        }

        if frame.group {
            self.painter.pop_transparency_group();
        }
    }

    fn push_clip(&mut self, clip: &ClipPath, _: &Cx<'_, 'a>) {
        let path = self.base_transform * clip.transform * clip.path.clone();

        if let Some(clip_rect) = path_as_rect(&path) {
            let cur_bbox = self.bbox();

            if cur_bbox
                .min_x()
                .is_nearly_greater_or_equal(clip_rect.min_x())
                && cur_bbox
                    .min_y()
                    .is_nearly_greater_or_equal(clip_rect.min_y())
                && cur_bbox.max_x().is_nearly_less_or_equal(clip_rect.max_x())
                && cur_bbox.max_y().is_nearly_less_or_equal(clip_rect.max_y())
            {
                self.clips.push(false);
                return;
            }

            self.painter.push_clip_rect(&clip_rect);
            self.push_bbox(clip_rect);
            self.clips.push(true);
            return;
        }

        let bbox = path.bounding_box();
        self.painter.push_clip_path(&path, clip.rule);
        self.push_bbox(bbox);
        self.clips.push(true);
    }

    fn pop_clip(&mut self, _: &Cx<'_, 'a>) {
        if self.clips.pop() == Some(true) {
            self.painter.pop_clip();
            self.bboxes.pop();
        }
    }

    fn paint_path(&mut self, path: &BezPath, op: PathOp, cx: &Cx<'_, 'a>) {
        if !cx.is_visible() {
            return;
        }

        let (fill, stroke) = match op {
            PathOp::None => (None, false),
            PathOp::Fill(rule) => (Some(rule), false),
            PathOp::Stroke => (None, true),
            PathOp::FillStroke(rule) => (Some(rule), true),
        };

        if let Some(rule) = fill {
            let props = self.draw_props(cx, PaintTarget::Fill);
            self.fill_path(path, rule, props);
        }

        if stroke {
            let props = self.draw_props(cx, PaintTarget::Stroke);
            let draw_mode = DrawMode::Stroke(cx.state().stroke_props().clone());
            self.draw_path(path, props, &draw_mode);
        }
    }

    fn show_text(&mut self, text: &ShownText<'_, 'a>, cx: &Cx<'_, 'a>) {
        let render_mode = cx.state().text().render_mode();

        if !cx.is_visible()
            || text.glyphs().is_empty()
            || !(render_mode.fill() || render_mode.stroke())
        {
            return;
        }

        let glyphs = text
            .glyphs()
            .iter()
            .map(|glyph| RunGlyph {
                glyph: text.glyph(glyph),
                transform: glyph.transform(),
            })
            .collect::<Vec<_>>();

        let writing_mode = if cx.ctx.text_state().font_horizontal() {
            WritingMode::Horizontal
        } else {
            WritingMode::Vertical
        };
        let run = GlyphRun {
            glyphs: &glyphs,
            writing_mode,
            placement: self.placement(),
        };

        let (fill, stroke) = if matches!(&glyphs[0].glyph, Glyph::Type3(_)) {
            (true, false)
        } else {
            (render_mode.fill(), render_mode.stroke())
        };

        if fill {
            let props = self.draw_props(cx, PaintTarget::Fill);
            let draw_mode = DrawMode::Fill(FillRule::NonZero);
            self.painter.draw_glyph_run(&run, props, &draw_mode);
        }

        if stroke {
            let props = self.draw_props(cx, PaintTarget::Stroke);
            let draw_mode = DrawMode::Stroke(cx.state().stroke_props().clone());
            self.painter.draw_glyph_run(&run, props, &draw_mode);
        }
    }

    fn draw_image(&mut self, image: &Image<'_>, cx: &Cx<'_, 'a>) {
        if !cx.is_visible() || cx.is_uncolored() && !image.is_stencil() {
            return;
        }

        let is_shape_glyph = cx.is_shape_glyph();
        let state = cx.state();
        let width = image.width() as f64;
        let height = image.height() as f64;
        let transform = self.base_transform
            * state.ctm()
            * Affine::new([1.0 / width, 0.0, 0.0, -1.0 / height, 0.0, 1.0]);

        if !is_shape_glyph {
            self.painter.push_transparency_group(TransparencyGroup {
                opacity: state.fill().alpha(),
                soft_mask: self.mask(state.soft_mask().filter(|_| !image.has_mask())),
                blend_mode: state.blend_mode(),
                isolated: false,
                knockout: false,
            });
        }

        // Outside of shape glyphs, the transparency group already applies the fill alpha.
        let alpha = if is_shape_glyph {
            state.fill().alpha()
        } else {
            1.0
        };
        let paint = self.paint(cx, state.paint_with_alpha(PaintTarget::Fill, alpha));

        self.painter.draw_image(
            image,
            DrawProps {
                transform,
                paint,
                soft_mask: None,
                blend_mode: BlendMode::default(),
            },
        );

        if !is_shape_glyph {
            self.painter.pop_transparency_group();
        }
    }

    fn paint_shading(&mut self, shading: &Shading<'a>, cx: &Cx<'_, 'a>) {
        if !cx.is_visible() || cx.is_uncolored() {
            return;
        }

        let Some(mut data) = shading.data() else {
            return;
        };

        data.background = None;

        let state = cx.state();
        let transform = self.base_transform * state.ctm();

        let mut bbox = self.bbox();
        if let Some(bounds) = data.mesh_bounds {
            // Snapped outwards so the sampled texture stays aligned with device pixels.
            let bounds = transform.transform_rect_bbox(bounds);
            bbox = bbox.intersect(bounds.expand().inflate(1.0, 1.0));
        }

        let mut pattern = Pattern::Shading(ShadingPattern::from_shading(
            data,
            state.transfer_function().cloned(),
        ));
        pattern.set_opacity(state.fill().alpha());
        pattern.pre_concat_transform(transform);

        let props = DrawProps {
            transform,
            paint: Paint::Pattern(Box::new(pattern)),
            soft_mask: self.mask(state.soft_mask()),
            blend_mode: state.blend_mode(),
        };
        let path = transform.inverse() * bbox.to_path(0.1);
        self.fill_path(&path, FillRule::NonZero, props);
    }
}

pub(crate) fn path_as_rect(path: &BezPath) -> Option<Rect> {
    let points = match path.elements() {
        [
            PathEl::MoveTo(first),
            PathEl::LineTo(second),
            PathEl::LineTo(third),
            PathEl::LineTo(fourth),
            PathEl::ClosePath,
        ] => [*first, *second, *third, *fourth, *first],
        [
            PathEl::MoveTo(first),
            PathEl::LineTo(second),
            PathEl::LineTo(third),
            PathEl::LineTo(fourth),
            PathEl::LineTo(last),
        ] if first.x.is_nearly_equal(last.x) && first.y.is_nearly_equal(last.y) => {
            [*first, *second, *third, *fourth, *last]
        }
        _ => return None,
    };

    let mut previous_axis = None;
    for edge in points.windows(2) {
        let same_x = edge[0].x.is_nearly_equal(edge[1].x);
        let same_y = edge[0].y.is_nearly_equal(edge[1].y);
        if same_x == same_y || previous_axis == Some(same_x) {
            return None;
        }
        previous_axis = Some(same_x);
    }

    Some(path.fast_bounding_box())
}

#[derive(Default)]
struct Frame {
    clip: bool,
    group: bool,
}

const ANNOTATION_HIDDEN: u32 = 1 << 1;
const ANNOTATION_NO_VIEW: u32 = 1 << 5;
