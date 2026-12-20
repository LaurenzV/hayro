use crate::device::{Content, Descend, Device};
use crate::font::{Type3Glyph, UNITS_PER_EM};
use crate::interpret;
use crate::interpret::state::TextState;
use hayro_syntax::content::TypedIter;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::dict::keys::RESOURCES;
use hayro_syntax::page::Resources;
use kurbo::Affine;

pub(crate) fn interpret_glyph<'a>(
    glyph: &Type3Glyph<'a>,
    device: &mut impl Device<'a>,
) -> Option<()> {
    let mut state = glyph.state.clone();
    state.ctm = state.ctm
        * glyph.transform
        * glyph.glyph.font().matrix()
        * Affine::scale(UNITS_PER_EM as f64);

    // The text state is reset for glyph procedures, the graphics state is kept.
    state.text_state = TextState::default();

    let program = glyph.glyph.program()?;
    let decoded = program.decoded_data().ok()?;
    let iter = TypedIter::new(decoded.as_ref());

    let is_shape_glyph = {
        let mut iter = iter.clone();
        let mut is_shape_glyph = true;

        while let Some(op) = iter.next() {
            match op {
                TypedInstruction::ShapeGlyph(_) => {
                    break;
                }
                TypedInstruction::ColorGlyph(_) => {
                    is_shape_glyph = false;
                    break;
                }
                _ => {}
            }
        }

        is_shape_glyph
    };

    let resources = program
        .dict()
        .get(RESOURCES)
        .or_else(|| glyph.glyph.font().resources())
        .map(Resources::new);
    let resources = resources.as_ref().unwrap_or(&glyph.parent_resources);

    let mut context = if is_shape_glyph || glyph.in_shape_glyph {
        glyph
            .nested
            .shape_glyph_context(state, glyph.root_transform)?
    } else {
        glyph.nested.context(state)?
    };
    context.is_uncolored |= glyph.in_uncolored;

    let cx = context.cx(resources);
    if device.begin_content(&Content::Type3Glyph(glyph), &cx) == Descend::Yes {
        interpret(iter, resources, &mut context, device);
        device.end_content(&context.cx(resources));
    }

    Some(())
}
