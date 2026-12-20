use crate::Annotation;
use crate::context::Context;
use crate::font::Type3Glyph;
use crate::interpret::state::{PaintState, PaintTarget, TextState};
use crate::pattern::TilingPattern;
use crate::x_object::Form;
use crate::{
    ActiveTransferFunction, BlendMode, FillRule, Image, Paint, Shading, ShownText, SoftMask,
    StrokeProps,
};
use hayro_syntax::object::{Dict, Name};
use hayro_syntax::page::{Page, Resources};
use kurbo::{Affine, BezPath};

/// A consumer of the graphics objects of a content stream, in content order.
pub trait Device<'a> {
    /// Called when entering a content stream; [`Device::end_content`] follows only on [`Descend::Yes`].
    fn begin_content(&mut self, _content: &Content<'_, 'a>, _cx: &Cx<'_, 'a>) -> Descend {
        Descend::Yes
    }
    /// Called when the interpreter leaves a content stream.
    fn end_content(&mut self, _cx: &Cx<'_, 'a>) {}
    /// Called at the start of a marked-content sequence with its tag and property list.
    fn begin_marked_content(
        &mut self,
        _tag: &Name<'_>,
        _properties: Option<&Dict<'_>>,
        _cx: &Cx<'_, 'a>,
    ) {
    }
    /// Called at the end of a marked-content sequence.
    fn end_marked_content(&mut self, _cx: &Cx<'_, 'a>) {}
    /// Called when a clip path is intersected with the current clip.
    fn push_clip(&mut self, _clip: &ClipPath, _cx: &Cx<'_, 'a>) {}
    /// Called when a clip pushed with [`Device::push_clip`] goes out of scope.
    fn pop_clip(&mut self, _cx: &Cx<'_, 'a>) {}
    /// Called when a path is painted or ended, in user space.
    fn paint_path(&mut self, _path: &BezPath, _op: PathOp, _cx: &Cx<'_, 'a>) {}
    /// Called for each text-showing operator for which a font is available.
    fn show_text(&mut self, _text: &ShownText<'_, 'a>, _cx: &Cx<'_, 'a>) {}
    /// Called when an image is painted.
    fn draw_image(&mut self, _image: &Image<'_>, _cx: &Cx<'_, 'a>) {}
    /// Called when a shading is painted with the `sh` operator.
    fn paint_shading(&mut self, _shading: &Shading<'a>, _cx: &Cx<'_, 'a>) {}
}

impl<'a, D: Device<'a> + ?Sized> Device<'a> for &mut D {
    fn begin_content(&mut self, content: &Content<'_, 'a>, cx: &Cx<'_, 'a>) -> Descend {
        (**self).begin_content(content, cx)
    }

    fn end_content(&mut self, cx: &Cx<'_, 'a>) {
        (**self).end_content(cx);
    }

    fn begin_marked_content(
        &mut self,
        tag: &Name<'_>,
        properties: Option<&Dict<'_>>,
        cx: &Cx<'_, 'a>,
    ) {
        (**self).begin_marked_content(tag, properties, cx);
    }

    fn end_marked_content(&mut self, cx: &Cx<'_, 'a>) {
        (**self).end_marked_content(cx);
    }

    fn push_clip(&mut self, clip: &ClipPath, cx: &Cx<'_, 'a>) {
        (**self).push_clip(clip, cx);
    }

    fn pop_clip(&mut self, cx: &Cx<'_, 'a>) {
        (**self).pop_clip(cx);
    }

    fn paint_path(&mut self, path: &BezPath, op: PathOp, cx: &Cx<'_, 'a>) {
        (**self).paint_path(path, op, cx);
    }

    fn show_text(&mut self, text: &ShownText<'_, 'a>, cx: &Cx<'_, 'a>) {
        (**self).show_text(text, cx);
    }

    fn draw_image(&mut self, image: &Image<'_>, cx: &Cx<'_, 'a>) {
        (**self).draw_image(image, cx);
    }

    fn paint_shading(&mut self, shading: &Shading<'a>, cx: &Cx<'_, 'a>) {
        (**self).paint_shading(shading, cx);
    }
}

impl<'a> Device<'a> for () {
    fn begin_content(&mut self, _: &Content<'_, 'a>, _: &Cx<'_, 'a>) -> Descend {
        Descend::Skip
    }
}

/// Whether the interpreter should interpret a content stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descend {
    /// Interpret the content stream.
    Yes,
    /// Skip the content stream.
    Skip,
}

/// How a path is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathOp {
    /// The path is ended without painting it, as with `n`.
    None,
    /// The path is filled.
    Fill(FillRule),
    /// The path is stroked.
    Stroke,
    /// The path is filled and then stroked.
    FillStroke(FillRule),
}

/// A clip path.
#[derive(Debug, Clone)]
pub struct ClipPath {
    /// The clipping path.
    pub path: BezPath,
    /// The fill rule.
    pub rule: FillRule,
    /// The transform from the space of `path` to the initial space of the page or pattern cell.
    pub transform: Affine,
}

/// A content stream entered by the interpreter.
#[non_exhaustive]
pub enum Content<'c, 'a> {
    /// The content stream of a page.
    Page(&'c Page<'a>),
    /// A form `XObject`.
    Form(&'c Form<'a>),
    /// An annotation, whose appearance stream follows as a [`Content::Form`].
    Annotation(&'c Annotation<'a>),
    /// The pattern cell of a tiling pattern.
    TilingPattern(&'c TilingPattern<'a>),
    /// The glyph description of a Type 3 glyph.
    Type3Glyph(&'c Type3Glyph<'a>),
    /// The transparency group of a soft mask.
    SoftMask(&'c SoftMask<'a>),
}

/// A read-only view of the interpreter at the current operator.
pub struct Cx<'c, 'a> {
    pub(crate) ctx: &'c Context<'a>,
    pub(crate) resources: &'c Resources<'a>,
}

impl<'c, 'a> Cx<'c, 'a> {
    /// Return the current graphics state.
    pub fn state(&self) -> GraphicsState<'c, 'a> {
        GraphicsState { ctx: self.ctx }
    }

    /// Whether the current content is visible according to its optional content.
    pub fn is_visible(&self) -> bool {
        self.ctx.ocg_state.is_visible()
    }

    /// Return the resources of the current content stream.
    pub fn resources(&self) -> &'c Resources<'a> {
        self.resources
    }

    /// Whether colour operators are ignored, as in uncoloured patterns and `d1` glyphs (8.6.8).
    pub fn is_uncolored(&self) -> bool {
        self.ctx.is_uncolored
    }

    pub(crate) fn is_shape_glyph(&self) -> bool {
        self.ctx.is_shape_glyph
    }
}

/// A view of the graphics state.
#[derive(Clone, Copy)]
pub struct GraphicsState<'c, 'a> {
    ctx: &'c Context<'a>,
}

impl<'c, 'a> GraphicsState<'c, 'a> {
    /// Return the transform from user space to the initial space of the page or pattern cell.
    pub fn ctm(&self) -> Affine {
        self.ctx.ctm()
    }

    /// Return the colour state used for filling.
    pub fn fill(&self) -> &'c PaintState<'a> {
        self.ctx.paint_state(PaintTarget::Fill)
    }

    /// Return the colour state used for stroking.
    pub fn stroke(&self) -> &'c PaintState<'a> {
        self.ctx.paint_state(PaintTarget::Stroke)
    }

    /// Return the fill paint in the initial space of the page or pattern cell, without transfer function.
    pub fn fill_paint(&self) -> Paint<'a> {
        self.paint(PaintTarget::Fill)
    }

    /// Return the stroke paint in the initial space of the page or pattern cell, without transfer function.
    pub fn stroke_paint(&self) -> Paint<'a> {
        self.paint(PaintTarget::Stroke)
    }

    /// Return the stroke properties.
    pub fn stroke_props(&self) -> &'c StrokeProps {
        self.ctx.stroke_props()
    }

    /// Return the text state.
    pub fn text(&self) -> &'c TextState<'a> {
        self.ctx.text_state()
    }

    /// Return the blend mode.
    pub fn blend_mode(&self) -> BlendMode {
        self.ctx.compositing().blend_mode
    }

    /// Return the soft mask.
    pub fn soft_mask(&self) -> Option<&'c SoftMask<'a>> {
        self.ctx.compositing().soft_mask.as_ref()
    }

    /// Return the transfer function.
    pub fn transfer_function(&self) -> Option<&'c ActiveTransferFunction> {
        self.ctx.compositing().transfer_function.as_ref()
    }

    pub(crate) fn paint(&self, target: PaintTarget) -> Paint<'a> {
        self.paint_with_alpha(target, self.ctx.paint_state(target).alpha)
    }

    pub(crate) fn paint_with_alpha(&self, target: PaintTarget, alpha: f32) -> Paint<'a> {
        self.ctx
            .paint_state(target)
            .to_paint(alpha, self.ctx.root_transform())
    }
}

/// A device that forwards every event to two devices, muting one while only it skips content.
pub struct Tee<A, B> {
    first: A,
    second: B,
    first_muted: u32,
    second_muted: u32,
}

impl<A, B> Tee<A, B> {
    /// Create a new device that forwards to `first` and then `second`.
    pub fn new(first: A, second: B) -> Self {
        Self {
            first,
            second,
            first_muted: 0,
            second_muted: 0,
        }
    }

    /// Return the two devices.
    pub fn into_inner(self) -> (A, B) {
        (self.first, self.second)
    }

    fn each<'a>(&mut self, mut f: impl FnMut(&mut dyn Device<'a>))
    where
        A: Device<'a>,
        B: Device<'a>,
    {
        if self.first_muted == 0 {
            f(&mut self.first);
        }

        if self.second_muted == 0 {
            f(&mut self.second);
        }
    }
}

impl<'a, A: Device<'a>, B: Device<'a>> Device<'a> for Tee<A, B> {
    fn begin_content(&mut self, content: &Content<'_, 'a>, cx: &Cx<'_, 'a>) -> Descend {
        let first = (self.first_muted == 0).then(|| self.first.begin_content(content, cx));
        let second = (self.second_muted == 0).then(|| self.second.begin_content(content, cx));

        if first != Some(Descend::Yes) && second != Some(Descend::Yes) {
            return Descend::Skip;
        }

        let mute = |muted: &mut u32, result: Option<Descend>| {
            if result != Some(Descend::Yes) {
                *muted += 1;
            }
        };
        mute(&mut self.first_muted, first);
        mute(&mut self.second_muted, second);

        Descend::Yes
    }

    fn end_content(&mut self, cx: &Cx<'_, 'a>) {
        if self.first_muted == 0 {
            self.first.end_content(cx);
        } else {
            self.first_muted -= 1;
        }

        if self.second_muted == 0 {
            self.second.end_content(cx);
        } else {
            self.second_muted -= 1;
        }
    }

    fn begin_marked_content(
        &mut self,
        tag: &Name<'_>,
        properties: Option<&Dict<'_>>,
        cx: &Cx<'_, 'a>,
    ) {
        self.each(|device| device.begin_marked_content(tag, properties, cx));
    }

    fn end_marked_content(&mut self, cx: &Cx<'_, 'a>) {
        self.each(|device| device.end_marked_content(cx));
    }

    fn push_clip(&mut self, clip: &ClipPath, cx: &Cx<'_, 'a>) {
        self.each(|device| device.push_clip(clip, cx));
    }

    fn pop_clip(&mut self, cx: &Cx<'_, 'a>) {
        self.each(|device| device.pop_clip(cx));
    }

    fn paint_path(&mut self, path: &BezPath, op: PathOp, cx: &Cx<'_, 'a>) {
        self.each(|device| device.paint_path(path, op, cx));
    }

    fn show_text(&mut self, text: &ShownText<'_, 'a>, cx: &Cx<'_, 'a>) {
        self.each(|device| device.show_text(text, cx));
    }

    fn draw_image(&mut self, image: &Image<'_>, cx: &Cx<'_, 'a>) {
        self.each(|device| device.draw_image(image, cx));
    }

    fn paint_shading(&mut self, shading: &Shading<'a>, cx: &Cx<'_, 'a>) {
        self.each(|device| device.paint_shading(shading, cx));
    }
}
