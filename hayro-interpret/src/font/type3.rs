use crate::cache::CacheKey;
use crate::device::Device;
use crate::font::{GlyphRun, Type3Glyph, UNITS_PER_EM};
use crate::interpret::state::TextState;
use crate::{ClipPath, DrawMode, DrawProps, ImageDrawProps};
use crate::{Image, Paint, Path};
use crate::{TransparencyGroup, interpret};
use hayro_syntax::content::TypedIter;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::dict::keys::RESOURCES;
use hayro_syntax::page::Resources;
use kurbo::Affine;

pub(crate) fn render_glyph<'a>(
    glyph: &Type3Glyph<'a>,
    transform: Affine,
    glyph_transform: Affine,
    paint: &Paint<'a>,
    device: &mut impl Device<'a>,
) -> Option<()> {
    let mut state = glyph.state.clone();
    let root_transform = transform
        * glyph_transform
        * glyph.glyph.font().matrix()
        * Affine::scale(UNITS_PER_EM as f64);
    state.ctm = root_transform;

    // The text state is reset for glyph procedures, the graphics state is kept.
    state.text_state = TextState::default();

    let program = glyph.glyph.program()?;
    let mut context = glyph.nested.context(state, glyph.bbox);

    if !context.begin_nested_interpretation(program.cache_key()) {
        return None;
    }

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

    let program_resources = program.dict().get(RESOURCES).map(Resources::new);
    let resources = program_resources
        .as_ref()
        .or_else(|| glyph.glyph.font().resources())
        .or(glyph.parent_resources.as_ref())?;

    context.is_uncolored = is_shape_glyph || glyph.in_uncolored;

    if is_shape_glyph || glyph.in_shape_glyph {
        context.shape_paints = Some((paint.clone(), glyph.stroke_paint.clone()));
        let mut device = Type3ShapeGlyphDevice(device);
        interpret(iter, resources, &mut context, &mut device);
    } else {
        interpret(iter, resources, &mut context, device);
    }

    Some(())
}

struct Type3ShapeGlyphDevice<'b, T>(&'b mut T);

// Only filling, stroking of paths and stencil masks are allowed.
impl<'a, T: Device<'a>> Device<'a> for Type3ShapeGlyphDevice<'_, T> {
    fn draw_path(&mut self, path: &Path, props: DrawProps<'a>, draw_mode: &DrawMode) {
        self.0.draw_path(path, props, draw_mode);
    }

    fn push_clip_path(&mut self, clip_path: &ClipPath) {
        self.0.push_clip_path(clip_path);
    }

    fn push_transparency_group(&mut self, _: TransparencyGroup<'_>) {}

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        self.0.draw_glyph_run(glyph_run, props, draw_mode);
    }

    fn pop_clip(&mut self) {
        self.0.pop_clip();
    }

    fn pop_transparency_group(&mut self) {}

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        if matches!(image, Image::Stencil(_)) {
            self.0.draw_image(image, props);
        }
    }
}
