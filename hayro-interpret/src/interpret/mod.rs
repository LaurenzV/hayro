use crate::FillRule;
use crate::color::{ColorComponents, ColorSpace};
use crate::context::Context;
use crate::convert::{convert_dash_array, convert_line_cap, convert_line_join};
use crate::device::{Content, Descend, Device, PathOp};
use crate::interpret::path::paint_path;
use crate::interpret::state::PaintTarget::{self, Fill, Stroke};
use crate::interpret::state::{TextRenderMode, handle_gs};
use crate::interpret::text::TextOperands;
use crate::pattern::Pattern;
use crate::shading::Shading;
use crate::x_object::{Image, XObject, with_optional_content};
use hayro_syntax::content::TypedIter;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::dict::keys::{ANNOTS, OC};
use hayro_syntax::object::{Array, Dict, Name, Number, Object, dict_or_stream};
use hayro_syntax::page::{Page, Resources};
use kurbo::{Affine, Point};
use rustc_hash::FxHashMap;
use smallvec::smallvec;

mod annotation;
pub(crate) mod path;
pub(crate) mod stack;
pub(crate) mod state;
pub(crate) mod text;

pub use annotation::Annotation;

/// Interpret the content stream and the annotations of a page.
pub fn interpret_page<'a>(
    page: &Page<'a>,
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
) {
    let resources = page.resources();

    if device.begin_content(&Content::Page(page), &context.cx(resources)) == Descend::Yes {
        interpret(page.typed_operations(), resources, context, device);
        device.end_content(&context.cx(resources));
    }

    if let Some(annot_arr) = page.raw().get::<Array<'_>>(ANNOTS) {
        for annot in annot_arr.filter_iter::<Dict<'_>>() {
            with_optional_content(&annot, context, |context| {
                annotation::interpret_annotation(&annot, resources, context, device);
            });
        }
    }
}

/// Interpret the instructions from `ops`.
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
        if context.is_uncolored && is_color_operator(&op) {
            continue;
        }

        match op {
            TypedInstruction::SaveState(_) => context.save_state(),
            TypedInstruction::RestoreState(_) => {
                // An unmatched `Q` must not restore the state saved on entry to this stream.
                if context.num_states() > num_states + 1 {
                    context.restore_state(resources, device);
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
                paint_path(context, device, resources, PathOp::Fill(FillRule::NonZero));
            }
            TypedInstruction::FillPathEvenOdd(_) => {
                paint_path(context, device, resources, PathOp::Fill(FillRule::EvenOdd));
            }
            TypedInstruction::StrokePath(_) => {
                paint_path(context, device, resources, PathOp::Stroke);
            }
            TypedInstruction::CloseAndStrokePath(_) => {
                context.path.close();
                paint_path(context, device, resources, PathOp::Stroke);
            }
            TypedInstruction::FillAndStrokeNonZero(_) => {
                let op = PathOp::FillStroke(FillRule::NonZero);
                paint_path(context, device, resources, op);
            }
            TypedInstruction::FillAndStrokeEvenOdd(_) => {
                let op = PathOp::FillStroke(FillRule::EvenOdd);
                paint_path(context, device, resources, op);
            }
            TypedInstruction::CloseFillAndStrokeNonZero(_) => {
                context.path.close();
                let op = PathOp::FillStroke(FillRule::NonZero);
                paint_path(context, device, resources, op);
            }
            TypedInstruction::CloseFillAndStrokeEvenOdd(_) => {
                context.path.close();
                let op = PathOp::FillStroke(FillRule::EvenOdd);
                paint_path(context, device, resources, op);
            }
            TypedInstruction::EndPath(_) => {
                paint_path(context, device, resources, PathOp::None);
            }
            TypedInstruction::Shading(s) => {
                if let Some(object) = resources.get_shading(s.0) {
                    let shading = Shading::new(object, context.object_cache());
                    device.paint_shading(&shading, &context.cx(resources));
                }
            }
            TypedInstruction::XObject(x) => {
                if let Some(x_object) = resources
                    .get_x_object(x.0)
                    .and_then(|s| XObject::new(&s, context, resources))
                {
                    x_object.draw(resources, context, device);
                }
            }
            TypedInstruction::InlineImage(i) => {
                if let Some(image) = Image::new(i.0, context, resources) {
                    image.draw(resources, context, device);
                }
            }
            TypedInstruction::BeginMarkedContent(bmc) => {
                context.ocg_state.begin_marked_content();
                device.begin_marked_content(bmc.0, None, &context.cx(resources));
            }
            TypedInstruction::BeginMarkedContentWithProperties(bdc) => {
                begin_marked_content_with_properties(context, device, resources, bdc.0, bdc.1);
            }
            TypedInstruction::EndMarkedContent(_) => {
                context.ocg_state.end_marked_content();
                device.end_marked_content(&context.cx(resources));
            }
            TypedInstruction::BeginText(_) => {
                context.text_state_mut().text_matrix = Affine::IDENTITY;
                context.text_state_mut().text_line_matrix = Affine::IDENTITY;
            }
            TypedInstruction::EndText(_) => text::end_text(context, device, resources),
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
                context.text_state_mut().render_mode = TextRenderMode::from_i64(r.0.as_i64());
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
                text::show_text(context, device, resources, TextOperands::Single(s.0));
            }
            TypedInstruction::ShowTexts(s) => {
                text::show_text(context, device, resources, TextOperands::Array(s.0));
            }
            TypedInstruction::NextLineAndShowText(n) => {
                text::next_line_using_leading(context);
                text::show_text(context, device, resources, TextOperands::Single(n.0));
            }
            TypedInstruction::ShowTextWithParameters(t) => {
                context.text_state_mut().word_space = t.0.as_f32();
                context.text_state_mut().char_space = t.1.as_f32();
                text::next_line_using_leading(context);
                text::show_text(context, device, resources, TextOperands::Single(t.2));
            }
            _ => {}
        }
    }

    // A pending path, including `W`/`W*`, can't continue past its content stream.
    context.path.reset();

    while context.num_states() > num_states {
        context.restore_state(resources, device);
    }
}

fn is_color_operator(op: &TypedInstruction<'_, '_>) -> bool {
    matches!(
        op,
        TypedInstruction::StrokeColorDeviceGray(_)
            | TypedInstruction::NonStrokeColorDeviceGray(_)
            | TypedInstruction::StrokeColorDeviceRgb(_)
            | TypedInstruction::NonStrokeColorDeviceRgb(_)
            | TypedInstruction::StrokeColorCmyk(_)
            | TypedInstruction::NonStrokeColorCmyk(_)
            | TypedInstruction::ColorSpaceStroke(_)
            | TypedInstruction::ColorSpaceNonStroke(_)
            | TypedInstruction::StrokeColor(_)
            | TypedInstruction::NonStrokeColor(_)
            | TypedInstruction::StrokeColorNamed(_)
            | TypedInstruction::NonStrokeColorNamed(_)
    )
}

fn set_device_color(
    context: &mut Context<'_>,
    target: PaintTarget,
    color_space: ColorSpace,
    color: ColorComponents,
) {
    let paint = context.paint_state_mut(target);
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

    let paint = context.paint_state_mut(target);
    if !color_space.is_pattern() {
        paint.pattern = None;
    }
    paint.color = color_space.initial_color();
    paint.color_space = color_space;
}

fn set_color(context: &mut Context<'_>, target: PaintTarget, components: &[Number]) {
    let paint = context.paint_state_mut(target);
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
    context.paint_state_mut(target).color = to_components(components);

    let pattern = pattern.and_then(|name| {
        let object = resources.get_pattern(name)?;
        Pattern::new(object, context, context.paint_state(target))
    });
    context.paint_state_mut(target).pattern = pattern;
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

    device.begin_marked_content(tag, properties.as_ref(), &context.cx(resources));
}
