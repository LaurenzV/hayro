use crate::context::Context;
use crate::device::Device;
use crate::font::{Glyph, GlyphRun, PositionedGlyph, UNITS_PER_EM, get_glyph};
use crate::interpret::state::{PaintTarget, TextStateFont};
use crate::{DrawMode, FillRule};
use hayro_cmap::WritingMode;
use hayro_syntax::object;
use hayro_syntax::object::{Array, Number, Object};
use hayro_syntax::page::Resources;
use kurbo::{Affine, BezPath};

pub(crate) fn show_text_string<'a>(
    ctx: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    text: &object::String<'_>,
) {
    begin_glyph_run(ctx);
    append_text_string(ctx, resources, text);
    show_glyph_run(ctx, device);
}

pub(crate) fn show_texts<'a>(
    ctx: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    texts: &Array<'_>,
) {
    begin_glyph_run(ctx);
    for obj in texts.iter::<Object<'_>>() {
        match obj {
            Object::Number(num) => ctx.text_state_mut().apply_adjustment(num.as_f32()),
            Object::String(text) => append_text_string(ctx, resources, &text),
            _ => {}
        }
    }
    show_glyph_run(ctx, device);
}

pub(crate) fn end_text<'a>(ctx: &mut Context<'a>, device: &mut impl Device<'a>) {
    let clip_paths = std::mem::take(&mut ctx.text_state_mut().clip_paths);

    if clip_paths.segments().next().is_some() {
        let clip_path = ctx.ctm() * clip_paths;
        ctx.push_clip_path(clip_path.into(), FillRule::NonZero, device);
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

#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum TextRenderingMode {
    #[default]
    Fill,
    Stroke,
    FillStroke,
    Invisible,
    FillAndClip,
    StrokeAndClip,
    FillAndStrokeAndClip,
    Clip,
}

impl TextRenderingMode {
    pub(crate) fn from_number(mode: Number) -> Self {
        match mode.as_i64() {
            Some(1) => Self::Stroke,
            Some(2) => Self::FillStroke,
            Some(3) => Self::Invisible,
            Some(4) => Self::FillAndClip,
            Some(5) => Self::StrokeAndClip,
            Some(6) => Self::FillAndStrokeAndClip,
            Some(7) => Self::Clip,
            _ => Self::Fill,
        }
    }

    fn fill(self) -> bool {
        matches!(
            self,
            Self::Fill | Self::FillStroke | Self::FillAndClip | Self::FillAndStrokeAndClip
        )
    }

    fn stroke(self) -> bool {
        matches!(
            self,
            Self::Stroke | Self::FillStroke | Self::StrokeAndClip | Self::FillAndStrokeAndClip
        )
    }

    fn clip(self) -> bool {
        matches!(
            self,
            Self::FillAndClip | Self::StrokeAndClip | Self::FillAndStrokeAndClip | Self::Clip
        )
    }
}

fn begin_glyph_run(ctx: &mut Context<'_>) {
    if ctx.text_state().font.is_none() {
        ctx.text_state_mut().font = ctx.fallback_font();
    }

    ctx.glyph_scratch.clear();
}

fn append_text_string<'a>(
    ctx: &mut Context<'a>,
    resources: &Resources<'a>,
    text: &object::String<'_>,
) {
    let Some(font) = ctx.text_state().font.clone() else {
        return;
    };

    let bytes = text.as_bytes();

    let show_glyphs = (matches!(font, TextStateFont::Font(_)) || bytes.is_ascii())
        && (ctx.ocg_state.is_visible() || ctx.text_state().render_mode.clip());

    let mut rest = bytes;
    while let Some(code) = font.read_code(rest) {
        rest = &rest[code.len as usize..];

        if show_glyphs {
            let origin_displacement = font.origin_displacement(code);
            let glyph_id = font.map_code(code);
            let transform = ctx.text_state().full_transform()
                * Affine::scale(1.0 / UNITS_PER_EM as f64)
                * Affine::translate(origin_displacement)
                * Affine::scale_non_uniform(font.glyph_stretch(glyph_id, code), 1.0);
            let glyph = get_glyph(&font, glyph_id, code, ctx, resources);

            ctx.glyph_scratch.push(PositionedGlyph { glyph, transform });
        }

        ctx.text_state_mut().apply_code_advance(code);
    }
}

fn show_glyph_run<'a>(ctx: &mut Context<'a>, device: &mut impl Device<'a>) {
    if ctx.glyph_scratch.is_empty() {
        return;
    }

    let render_mode = ctx.text_state().render_mode;
    let writing_mode = if ctx.text_state().font_horizontal() {
        WritingMode::Horizontal
    } else {
        WritingMode::Vertical
    };
    let run = GlyphRun {
        glyphs: &ctx.glyph_scratch,
        writing_mode,
    };

    if ctx.ocg_state.is_visible() {
        let (fill, stroke) = if matches!(&*run.glyphs[0], Glyph::Type3(_)) {
            (render_mode.fill() || render_mode.stroke(), false)
        } else {
            (render_mode.fill(), render_mode.stroke())
        };

        if !fill && !stroke {
            // Invisible text still reaches the device, e.g. for text extraction.
            // TODO: Pass clipping-only text with its own draw mode, so that devices
            // can tell it apart from invisible text.
            device.draw_glyph_run(
                &run,
                ctx.draw_props(PaintTarget::Fill),
                &DrawMode::Invisible,
            );
        }

        if fill {
            let draw_mode = DrawMode::Fill(FillRule::NonZero);
            device.draw_glyph_run(&run, ctx.draw_props(PaintTarget::Fill), &draw_mode);
        }

        if stroke {
            let draw_mode = DrawMode::Stroke(ctx.stroke_props().clone());
            device.draw_glyph_run(&run, ctx.draw_props(PaintTarget::Stroke), &draw_mode);
        }
    }

    let clip_path = render_mode.clip().then(|| {
        let mut clip_path = BezPath::new();
        for glyph in run.glyphs() {
            clip_glyph(&mut clip_path, glyph);
        }
        clip_path
    });

    if let Some(clip_path) = clip_path {
        ctx.text_state_mut().clip_paths.extend(clip_path);
    }

    ctx.glyph_scratch.clear();
}

fn clip_glyph(clip_path: &mut BezPath, glyph: &PositionedGlyph<'_>) {
    match &**glyph {
        Glyph::Outline(outline_glyph) => {
            let outline = glyph.transform() * outline_glyph.outline();
            let has_outline = outline.segments().next().is_some();

            if has_outline {
                clip_path.extend(outline);
            }
        }
        Glyph::Type3(_) => {}
    }
}
