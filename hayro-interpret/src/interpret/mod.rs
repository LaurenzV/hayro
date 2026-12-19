use crate::FillRule;
use crate::color::{ColorComponents, ColorSpace};
use crate::context::Context;
use crate::convert::{convert_dash_array, convert_line_cap, convert_line_join};
use crate::device::Device;
use crate::interpret::path::{draw_shading, end_path, fill_path, fill_stroke_path, stroke_path};
use crate::interpret::state::PaintTarget::{self, Fill, Stroke};
use crate::interpret::state::handle_gs;
use crate::interpret::text::TextRenderingMode;
use crate::pattern::Pattern;
use crate::util::RectExt;
use crate::x_object::{FormXObject, ImageXObject, XObject};
use bitflags::bitflags;
use hayro_syntax::content::TypedIter;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::dict::keys::{ANNOTS, AP, AS, F, N, OC, RECT};
use hayro_syntax::object::{Array, Dict, Name, Number, Object, Rect, Stream, dict_or_stream};
use hayro_syntax::page::{Page, Resources};
use kurbo::{Affine, Point, Shape};
use rustc_hash::FxHashMap;
use smallvec::smallvec;
use std::sync::Arc;

pub(crate) mod path;
pub(crate) mod stack;
pub(crate) mod state;
mod text;

pub use state::ActiveTransferFunction;

pub use hayro_font::{CMapResolverFn, FontResolverFn};

/// Interpret the page and render it into the device.
pub fn interpret_page<'a>(
    page: &Page<'a>,
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
) {
    let resources = page.resources();
    let render_content = context.settings.render_content;

    if render_content.contains(RenderContent::PAGE) {
        interpret(page.typed_operations(), resources, context, device);
    }

    if render_content.contains(RenderContent::ANNOTATIONS)
        && let Some(annot_arr) = page.raw().get::<Array<'_>>(ANNOTS)
    {
        for annot in annot_arr.filter_iter::<Dict<'_>>() {
            interpret_annotation(&annot, resources, context, device);
        }
    }
}

/// Interpret the instructions from `ops` and render them into the device.
pub fn interpret<'a>(
    mut ops: TypedIter<'_>,
    resources: &Resources<'a>,
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
) {
    let num_states = context.num_states();
    let mut font_dict_cache = FxHashMap::<Name<'a>, Dict<'a>>::default();

    context.save_state();

    while let Some(op) = ops.next() {
        match op {
            TypedInstruction::SaveState(_) => context.save_state(),
            TypedInstruction::RestoreState(_) => {
                // An unmatched `Q` must not restore the state saved on entry to this stream.
                if context.num_states() > num_states + 1 {
                    context.restore_state(device);
                }
            }
            TypedInstruction::Transform(t) => context.pre_concat_transform(t),
            TypedInstruction::SetGraphicsState(gs) => {
                if let Some(gs) = resources.get_ext_g_state(gs.0) {
                    handle_gs(&gs, context, resources);
                }
            }
            TypedInstruction::LineWidth(w) => {
                context.stroke_props_mut().line_width = w.0.as_f32();
            }
            TypedInstruction::LineCap(c) => {
                context.stroke_props_mut().line_cap = convert_line_cap(c);
            }
            TypedInstruction::LineJoin(j) => {
                context.stroke_props_mut().line_join = convert_line_join(j);
            }
            TypedInstruction::MiterLimit(l) => {
                context.stroke_props_mut().miter_limit = l.0.as_f32();
            }
            TypedInstruction::DashPattern(p) => {
                context.stroke_props_mut().dash_offset = p.1.as_f32();
                context.stroke_props_mut().dash_array = convert_dash_array(p.0);
            }
            TypedInstruction::StrokeColorDeviceGray(c) => {
                let color = smallvec![c.0.as_f32()];
                set_device_color(context, Stroke, ColorSpace::device_gray(), color);
            }
            TypedInstruction::NonStrokeColorDeviceGray(c) => {
                let color = smallvec![c.0.as_f32()];
                set_device_color(context, Fill, ColorSpace::device_gray(), color);
            }
            TypedInstruction::StrokeColorDeviceRgb(c) => {
                let color = smallvec![c.0.as_f32(), c.1.as_f32(), c.2.as_f32()];
                set_device_color(context, Stroke, ColorSpace::device_rgb(), color);
            }
            TypedInstruction::NonStrokeColorDeviceRgb(c) => {
                let color = smallvec![c.0.as_f32(), c.1.as_f32(), c.2.as_f32()];
                set_device_color(context, Fill, ColorSpace::device_rgb(), color);
            }
            TypedInstruction::StrokeColorCmyk(c) => {
                let color = smallvec![c.0.as_f32(), c.1.as_f32(), c.2.as_f32(), c.3.as_f32()];
                set_device_color(context, Stroke, ColorSpace::device_cmyk(), color);
            }
            TypedInstruction::NonStrokeColorCmyk(c) => {
                let color = smallvec![c.0.as_f32(), c.1.as_f32(), c.2.as_f32(), c.3.as_f32()];
                set_device_color(context, Fill, ColorSpace::device_cmyk(), color);
            }
            TypedInstruction::ColorSpaceStroke(c) => {
                set_color_space(context, resources, Stroke, c.0);
            }
            TypedInstruction::ColorSpaceNonStroke(c) => {
                set_color_space(context, resources, Fill, c.0);
            }
            TypedInstruction::StrokeColor(c) => set_color(context, Stroke, &c.0),
            TypedInstruction::NonStrokeColor(c) => set_color(context, Fill, &c.0),
            TypedInstruction::StrokeColorNamed(n) => {
                set_pattern_color(context, resources, Stroke, &n.0, n.1);
            }
            TypedInstruction::NonStrokeColorNamed(n) => {
                set_pattern_color(context, resources, Fill, &n.0, n.1);
            }
            TypedInstruction::MoveTo(m) => {
                context.path.move_to(Point::new(m.0.as_f64(), m.1.as_f64()));
            }
            TypedInstruction::LineTo(l) => {
                context.path.line_to(Point::new(l.0.as_f64(), l.1.as_f64()));
            }
            TypedInstruction::CubicTo(c) => context.path.curve_to(
                Point::new(c.0.as_f64(), c.1.as_f64()),
                Point::new(c.2.as_f64(), c.3.as_f64()),
                Point::new(c.4.as_f64(), c.5.as_f64()),
            ),
            TypedInstruction::CubicStartTo(c) => context.path.curve_v(
                Point::new(c.0.as_f64(), c.1.as_f64()),
                Point::new(c.2.as_f64(), c.3.as_f64()),
            ),
            TypedInstruction::CubicEndTo(c) => context.path.curve_y(
                Point::new(c.0.as_f64(), c.1.as_f64()),
                Point::new(c.2.as_f64(), c.3.as_f64()),
            ),
            TypedInstruction::RectPath(r) => {
                context
                    .path
                    .rect(r.0.as_f64(), r.1.as_f64(), r.2.as_f64(), r.3.as_f64());
            }
            TypedInstruction::ClosePath(_) => context.path.close(),
            TypedInstruction::ClipNonZero(_) => context.path.set_clip(FillRule::NonZero),
            TypedInstruction::ClipEvenOdd(_) => context.path.set_clip(FillRule::EvenOdd),
            TypedInstruction::FillPathNonZero(_)
            | TypedInstruction::FillPathNonZeroCompatibility(_) => {
                fill_path(context, device, FillRule::NonZero);
            }
            TypedInstruction::FillPathEvenOdd(_) => {
                fill_path(context, device, FillRule::EvenOdd);
            }
            TypedInstruction::StrokePath(_) => stroke_path(context, device),
            TypedInstruction::CloseAndStrokePath(_) => {
                context.path.close();
                stroke_path(context, device);
            }
            TypedInstruction::FillAndStrokeNonZero(_) => {
                fill_stroke_path(context, device, FillRule::NonZero);
            }
            TypedInstruction::FillAndStrokeEvenOdd(_) => {
                fill_stroke_path(context, device, FillRule::EvenOdd);
            }
            TypedInstruction::CloseFillAndStrokeNonZero(_) => {
                context.path.close();
                fill_stroke_path(context, device, FillRule::NonZero);
            }
            TypedInstruction::CloseFillAndStrokeEvenOdd(_) => {
                context.path.close();
                fill_stroke_path(context, device, FillRule::EvenOdd);
            }
            TypedInstruction::EndPath(_) => end_path(context, device),
            TypedInstruction::Shading(s) => draw_shading(context, device, resources, s.0),
            TypedInstruction::XObject(x) => {
                if let Some(x_object) = resources
                    .get_x_object(x.0)
                    .and_then(|s| XObject::new(&s, context, resources))
                {
                    x_object.draw(resources, context, device);
                }
            }
            TypedInstruction::InlineImage(i) => {
                if let Some(x_object) = ImageXObject::new(i.0, context, resources) {
                    x_object.draw(context, device);
                }
            }
            TypedInstruction::BeginMarkedContent(bmc) => {
                context.ocg_state.begin_marked_content();
                device.begin_marked_content(bmc.0, None);
            }
            TypedInstruction::BeginMarkedContentWithProperties(bdc) => {
                begin_marked_content_with_properties(context, device, resources, bdc.0, bdc.1);
            }
            TypedInstruction::EndMarkedContent(_) => {
                context.ocg_state.end_marked_content();
                device.end_marked_content();
            }
            TypedInstruction::BeginText(_) => {
                context.text_state_mut().text_matrix = Affine::IDENTITY;
                context.text_state_mut().text_line_matrix = Affine::IDENTITY;
            }
            TypedInstruction::EndText(_) => text::end_text(context, device),
            TypedInstruction::SetTextMatrix(m) => {
                let m = Affine::new([
                    m.0.as_f64(),
                    m.1.as_f64(),
                    m.2.as_f64(),
                    m.3.as_f64(),
                    m.4.as_f64(),
                    m.5.as_f64(),
                ]);
                context.text_state_mut().text_line_matrix = m;
                context.text_state_mut().text_matrix = m;
            }
            TypedInstruction::TextFont(t) => {
                let font = if let Some(font_dict) = font_dict_cache.get(t.0).cloned() {
                    context.resolve_font(&font_dict)
                } else if let Some(font_dict) = resources.get_font(t.0) {
                    font_dict_cache.insert(t.0.clone(), font_dict.clone());
                    context.resolve_font(&font_dict)
                } else {
                    context.fallback_font()
                };

                context.text_state_mut().font_size = t.1.as_f32();
                context.text_state_mut().font = font;
            }
            TypedInstruction::CharacterSpacing(c) => {
                context.text_state_mut().char_space = c.0.as_f32();
            }
            TypedInstruction::WordSpacing(w) => {
                context.text_state_mut().word_space = w.0.as_f32();
            }
            TypedInstruction::HorizontalScaling(h) => {
                context.text_state_mut().horizontal_scaling = h.0.as_f32();
            }
            TypedInstruction::TextLeading(tl) => {
                context.text_state_mut().leading = tl.0.as_f32();
            }
            TypedInstruction::TextRise(t) => {
                context.text_state_mut().rise = t.0.as_f32();
            }
            TypedInstruction::TextRenderingMode(r) => {
                context.text_state_mut().render_mode = TextRenderingMode::from_i64(r.0.as_i64());
            }
            TypedInstruction::NextLine(n) => {
                text::next_line(context, n.0.as_f64(), n.1.as_f64());
            }
            TypedInstruction::NextLineAndSetLeading(n) => {
                let (tx, ty) = (n.0.as_f64(), n.1.as_f64());
                context.text_state_mut().leading = -ty as f32;
                text::next_line(context, tx, ty);
            }
            TypedInstruction::NextLineUsingLeading(_) => text::next_line_using_leading(context),
            TypedInstruction::ShowText(s) => {
                text::show_text_string(context, device, resources, s.0);
            }
            TypedInstruction::ShowTexts(s) => text::show_texts(context, device, resources, s.0),
            TypedInstruction::NextLineAndShowText(n) => {
                text::next_line_using_leading(context);
                text::show_text_string(context, device, resources, n.0);
            }
            TypedInstruction::ShowTextWithParameters(t) => {
                context.text_state_mut().word_space = t.0.as_f32();
                context.text_state_mut().char_space = t.1.as_f32();
                text::next_line_using_leading(context);
                text::show_text_string(context, device, resources, t.2);
            }
            _ => {}
        }
    }

    // A pending path, including `W`/`W*`, can't continue past its content stream.
    context.path.reset();

    while context.num_states() > num_states {
        context.restore_state(device);
    }
}

#[derive(Clone)]
/// Settings that should be applied during the interpretation process.
pub struct InterpreterSettings {
    /// Resolves fonts that aren't embedded in the PDF, including the standard 14 fonts.
    pub font_resolver: FontResolverFn,
    /// Resolves cmaps that aren't embedded in the PDF.
    pub cmap_resolver: CMapResolverFn,
    /// Receives the warnings emitted during interpretation.
    pub warning_sink: WarningSinkFn,
    /// Which parts of a page should be rendered.
    pub render_content: RenderContent,
}

impl Default for InterpreterSettings {
    fn default() -> Self {
        Self {
            #[cfg(not(feature = "embed-fonts"))]
            font_resolver: Arc::new(|_| None),
            #[cfg(feature = "embed-fonts")]
            font_resolver: Arc::new(|query| match query {
                crate::font::FontQuery::Standard(s) => Some(s.font_data()),
                crate::font::FontQuery::Fallback(f) => Some(f.pick_standard_font().font_data()),
            }),
            #[cfg(feature = "embed-cmaps")]
            cmap_resolver: Arc::new(hayro_cmap::load_embedded),
            #[cfg(not(feature = "embed-cmaps"))]
            cmap_resolver: Arc::new(|_| None),
            warning_sink: Arc::new(|_| {}),
            render_content: RenderContent::all(),
        }
    }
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

#[derive(Copy, Clone, Debug)]
/// Warnings that can occur while interpreting a PDF file.
#[non_exhaustive]
pub enum InterpreterWarning {
    /// A font could not be loaded.
    UnsupportedFont,
    /// An image failed to decode.
    ImageDecodeFailure,
    /// The normal appearance of an annotation could not be loaded.
    UnresolvedAnnotationAppearance,
}

/// A callback function for resolving warnings during interpretation.
pub type WarningSinkFn = Arc<dyn Fn(InterpreterWarning) + Send + Sync>;

const ANNOTATION_HIDDEN: u32 = 1 << 1;
const ANNOTATION_NO_VIEW: u32 = 1 << 5;

fn interpret_annotation<'a>(
    annot: &Dict<'a>,
    resources: &Resources<'a>,
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
) {
    let flags = annot.get::<u32>(F).unwrap_or(0);

    if flags & (ANNOTATION_HIDDEN | ANNOTATION_NO_VIEW) != 0 {
        return;
    }

    if let Some(apx) = appearance_stream(annot).and_then(|o| FormXObject::new(&o)) {
        let Some(rect) = annot.get::<Rect>(RECT) else {
            return;
        };

        let annot_rect = rect.to_kurbo();
        let transformed_rect = (apx.matrix
            * kurbo::Rect::new(
                apx.bbox[0] as f64,
                apx.bbox[1] as f64,
                apx.bbox[2] as f64,
                apx.bbox[3] as f64,
            )
            .to_path(0.1))
        .bounding_box();

        let sx = annot_rect.width() / transformed_rect.width();
        let sy = annot_rect.height() / transformed_rect.height();
        let affine = Affine::new([
            sx,
            0.0,
            0.0,
            sy,
            annot_rect.x0 - sx * transformed_rect.x0,
            annot_rect.y0 - sy * transformed_rect.y0,
        ]);

        context.save_state();
        context.pre_concat_affine(affine);
        context.push_root_transform();

        apx.draw(resources, context, device);
        context.pop_root_transform();
        context.restore_state(device);
    } else if annot.get::<Dict<'_>>(AP).is_some() {
        (context.settings.warning_sink)(InterpreterWarning::UnresolvedAnnotationAppearance);
    }
}

fn appearance_stream<'a>(annot: &Dict<'a>) -> Option<Stream<'a>> {
    match annot.get::<Dict<'_>>(AP)?.get::<Object<'_>>(N)? {
        Object::Stream(stream) => Some(stream),
        Object::Dict(states) => annot
            .get::<Name<'_>>(AS)
            .and_then(|state| states.get::<Stream<'_>>(state))
            .or_else(|| states.get::<Stream<'_>>(b"Off")),
        _ => None,
    }
}

fn set_device_color(
    context: &mut Context<'_>,
    target: PaintTarget,
    color_space: ColorSpace,
    color: ColorComponents,
) {
    let paint = context.paint_mut(target);
    paint.color_space = color_space;
    paint.color = color;
    paint.pattern = None;
}

fn set_color_space<'a>(
    context: &mut Context<'a>,
    resources: &Resources<'a>,
    target: PaintTarget,
    name: &Name<'_>,
) {
    let color_space = context
        .get_color_space(resources, name)
        .unwrap_or(ColorSpace::device_gray());

    let paint = context.paint_mut(target);
    if !color_space.is_pattern() {
        paint.pattern = None;
    }
    paint.color = color_space.initial_color();
    paint.color_space = color_space;
}

fn set_color(context: &mut Context<'_>, target: PaintTarget, components: &[Number]) {
    let paint = context.paint_mut(target);
    paint.color = to_components(components);
    paint.pattern = None;
}

fn set_pattern_color<'a>(
    context: &mut Context<'a>,
    resources: &Resources<'a>,
    target: PaintTarget,
    components: &[Number],
    pattern: Option<&Name<'_>>,
) {
    context.paint_mut(target).color = to_components(components);

    let pattern = pattern.and_then(|name| {
        let object = resources.get_pattern(name)?;
        Pattern::new(object, context, context.paint(target))
    });
    context.paint_mut(target).pattern = pattern;
}

fn to_components(numbers: &[Number]) -> ColorComponents {
    numbers.iter().map(|n| n.as_f32()).collect()
}

fn begin_marked_content_with_properties<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    tag: &Name<'_>,
    properties: &Object<'_>,
) {
    let (properties, oc) = match properties {
        Object::Name(name) => {
            let dict = resources.properties.get::<Dict<'_>>(name);
            let oc = resources
                .properties
                .get_ref(name.as_ref())
                .map(|r| (dict.clone().unwrap_or_default(), r));
            (dict, oc)
        }
        other => match dict_or_stream(other) {
            Some((props, _)) => {
                let oc = props
                    .get_ref(OC)
                    .map(|r| (props.get::<Dict<'_>>(OC).unwrap_or_default(), r));
                (Some(props.clone()), oc)
            }
            None => (None, None),
        },
    };

    if let Some((dict, oc_ref)) = oc {
        context.ocg_state.begin_ocg(&dict, oc_ref.into());
    } else {
        context.ocg_state.begin_marked_content();
    }

    device.begin_marked_content(tag, properties.as_ref());
}
