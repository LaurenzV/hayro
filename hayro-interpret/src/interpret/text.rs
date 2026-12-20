use crate::FillRule;
use crate::context::Context;
use crate::device::{ClipPath, Device};
use crate::font::{FontGlyph, Glyph, PositionedGlyph, Type3Glyph, UNITS_PER_EM};
use crate::interpret::state::{TextState, TextStateFont};
use hayro_cmap::BfString;
use hayro_syntax::object;
use hayro_syntax::object::{Array, Object};
use hayro_syntax::page::Resources;
use kurbo::{Affine, BezPath};

/// The operands of a text-showing operator, with their layout.
pub struct ShownText<'t, 'a> {
    operands: TextOperands<'t>,
    glyphs: &'t [PositionedGlyph],
    font: &'t TextStateFont<'a>,
    ctx: &'t Context<'a>,
    resources: &'t Resources<'a>,
}

impl<'t, 'a> ShownText<'t, 'a> {
    /// Return the operands as written: one string, or the strings and adjustments of `TJ`.
    pub fn items(&self) -> impl Iterator<Item = TextItem<'t>> + '_ {
        let (single, array) = match self.operands {
            TextOperands::Single(string) => (Some(TextItem::String(string.clone())), None),
            TextOperands::Array(array) => (None, Some(array)),
        };

        single.into_iter().chain(
            array
                .into_iter()
                .flat_map(|array| array.iter::<Object<'t>>())
                .filter_map(|object| match object {
                    Object::Number(number) => Some(TextItem::Adjustment(number.as_f32())),
                    Object::String(string) => Some(TextItem::String(string)),
                    _ => None,
                }),
        )
    }

    /// Return the glyphs that are shown, in order.
    pub fn glyphs(&self) -> &'t [PositionedGlyph] {
        self.glyphs
    }

    /// Return the Unicode text of a glyph shown by this operator, if it can be determined.
    pub fn unicode(&self, glyph: &PositionedGlyph) -> Option<BfString> {
        self.font.unicode(glyph.char_code)
    }

    /// Return the glyph object of a glyph shown by this operator.
    pub fn glyph(&self, glyph: &PositionedGlyph) -> Glyph<'a> {
        match self.font.glyph(glyph.glyph_id, glyph.char_code) {
            FontGlyph::Outline(outline) => Glyph::Outline(outline),
            FontGlyph::Type3(type3) => Glyph::Type3(Box::new(Type3Glyph::new(
                type3,
                glyph.transform,
                self.ctx,
                self.resources,
            ))),
        }
    }
}

/// An operand of a text-showing operator.
#[derive(Clone, Debug)]
pub enum TextItem<'t> {
    /// A string of character codes.
    String(object::String<'t>),
    /// A `TJ` adjustment, in thousandths of text space units.
    Adjustment(f32),
}

pub(crate) enum TextOperands<'t> {
    Single(&'t object::String<'t>),
    Array(&'t Array<'t>),
}

pub(crate) fn show_text<'a>(
    ctx: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    operands: TextOperands<'_>,
) {
    if ctx.text_state().font.is_none() {
        ctx.text_state_mut().font = ctx.fallback_font();
    }

    let mut glyphs = std::mem::take(&mut ctx.glyph_scratch);
    glyphs.clear();
    let text_matrix = layout(ctx.text_state(), &operands, &mut glyphs);

    if let Some(font) = &ctx.text_state().font {
        let text = ShownText {
            operands,
            glyphs: &glyphs,
            font,
            ctx,
            resources,
        };
        device.show_text(&text, &ctx.cx(resources));
    }

    if ctx.text_state().render_mode.clip() {
        add_clip_glyphs(ctx, &glyphs);
    }

    ctx.text_state_mut().text_matrix = text_matrix;
    ctx.glyph_scratch = glyphs;
}

pub(crate) fn end_text<'a>(
    ctx: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
) {
    let clip_paths = std::mem::take(&mut ctx.text_state_mut().clip_paths);

    if clip_paths.segments().next().is_some() {
        let clip = ClipPath {
            path: clip_paths,
            rule: FillRule::NonZero,
            transform: ctx.ctm(),
        };
        ctx.push_clip(clip, resources, device);
    }
}

pub(crate) fn next_line_using_leading(ctx: &mut Context<'_>) {
    next_line(ctx, 0.0, -ctx.text_state().leading as f64);
}

pub(crate) fn next_line(ctx: &mut Context<'_>, tx: f64, ty: f64) {
    let new_matrix = ctx.text_state().text_line_matrix * Affine::translate((tx, ty));
    ctx.text_state_mut().text_line_matrix = new_matrix;
    ctx.text_state_mut().text_matrix = new_matrix;
}

fn layout(
    state: &TextState<'_>,
    operands: &TextOperands<'_>,
    glyphs: &mut Vec<PositionedGlyph>,
) -> Affine {
    let mut text_matrix = state.text_matrix;

    match operands {
        TextOperands::Single(string) => {
            layout_string(state, string.as_bytes(), &mut text_matrix, glyphs);
        }
        TextOperands::Array(array) => {
            for object in array.iter::<Object<'_>>() {
                match object {
                    Object::Number(number) => text_matrix *= state.adjustment(number.as_f32()),
                    Object::String(string) => {
                        layout_string(state, string.as_bytes(), &mut text_matrix, glyphs);
                    }
                    _ => {}
                }
            }
        }
    }

    text_matrix
}

fn layout_string(
    state: &TextState<'_>,
    bytes: &[u8],
    text_matrix: &mut Affine,
    glyphs: &mut Vec<PositionedGlyph>,
) {
    let Some(font) = &state.font else {
        return;
    };

    // The fallback font only stands in for text that is plain ASCII.
    let show_glyphs = matches!(font, TextStateFont::Font(_)) || bytes.is_ascii();

    let mut rest = bytes;
    while let Some(code) = font.read_code(rest) {
        rest = &rest[code.len as usize..];
        let advance = state.code_advance(code);

        if show_glyphs {
            let glyph_id = font.map_code(code);
            let transform = *text_matrix
                * state.temp_transform()
                * Affine::scale(1.0 / UNITS_PER_EM as f64)
                * Affine::translate(font.origin_displacement(code))
                * Affine::scale_non_uniform(font.glyph_stretch(glyph_id, code), 1.0);

            glyphs.push(PositionedGlyph {
                char_code: code,
                glyph_id,
                transform,
                advance,
            });
        }

        *text_matrix *= Affine::translate(advance);
    }
}

fn add_clip_glyphs(ctx: &mut Context<'_>, glyphs: &[PositionedGlyph]) {
    let Some(font) = ctx.text_state().font.clone() else {
        return;
    };

    let mut clip_path = BezPath::new();
    for glyph in glyphs {
        if let FontGlyph::Outline(outline) = font.glyph(glyph.glyph_id, glyph.char_code) {
            let outline = glyph.transform * outline.outline();

            if outline.segments().next().is_some() {
                clip_path.extend(outline);
            }
        }
    }

    ctx.text_state_mut().clip_paths.extend(clip_path);
}
