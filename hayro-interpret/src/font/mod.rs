//! Interacting with the different kinds of PDF fonts.

use crate::context::{Context, NestedContext};
use crate::device::Device;
use crate::interpret::state::{PaintTarget, State};
use crate::util::hash128;
use crate::{CacheKey, Paint};
use hayro_cmap::{BfString, WritingMode};
use hayro_syntax::object::Dict;
use hayro_syntax::page::Resources;
use kurbo::{Affine, Rect};
use std::ops::Deref;

mod type3;

pub(crate) use hayro_font::{CharCode, Font, FontCache, FontGlyph, UNITS_PER_EM};
pub use hayro_font::{
    FallbackFontQuery, FontData, FontQuery, FontStretch, GlyphId, GlyphIdentifier, HintingCache,
    OutlineFontData, OutlineGlyph, StandardFont,
};

/// A glyph that can be drawn.
pub enum Glyph<'a> {
    /// A glyph defined by an outline.
    Outline(OutlineGlyph),
    /// A type3 glyph, defined by PDF drawing instructions.
    Type3(Box<Type3Glyph<'a>>),
}

impl Glyph<'_> {
    /// Return the Unicode text of the glyph, if it can be determined.
    pub fn as_unicode(&self) -> Option<BfString> {
        match self {
            Glyph::Outline(g) => g.as_unicode(),
            Glyph::Type3(g) => g.as_unicode(),
        }
    }

    /// Return the character code (not the CID) that selected this glyph.
    pub fn char_code(&self) -> u32 {
        match self {
            Glyph::Outline(g) => g.char_code(),
            Glyph::Type3(g) => g.char_code(),
        }
    }
}

/// A glyph and its position within a [`GlyphRun`].
pub struct PositionedGlyph<'a> {
    pub(crate) glyph: Glyph<'a>,
    pub(crate) transform: Affine,
}

impl PositionedGlyph<'_> {
    /// Return the transform that places this glyph in text space.
    pub fn transform(&self) -> Affine {
        self.transform
    }
}

impl<'a> Deref for PositionedGlyph<'a> {
    type Target = Glyph<'a>;

    fn deref(&self) -> &Self::Target {
        &self.glyph
    }
}

/// A fully materialized run of positioned glyphs.
pub struct GlyphRun<'run, 'a> {
    pub(crate) glyphs: &'run [PositionedGlyph<'a>],
    pub(crate) writing_mode: WritingMode,
    pub(crate) font_dict: Option<&'run Dict<'a>>,
}

impl<'run, 'a> GlyphRun<'run, 'a> {
    /// Return the glyphs in the run.
    pub fn glyphs(&self) -> &'run [PositionedGlyph<'a>] {
        self.glyphs
    }

    /// Return the writing mode of the font the run was shown with.
    pub fn writing_mode(&self) -> WritingMode {
        self.writing_mode
    }

    /// Return the font dictionary of the run, if any.
    pub fn font_dict(&self) -> Option<&'run Dict<'a>> {
        self.font_dict
    }
}

/// A type3 glyph.
#[derive(Clone)]
pub struct Type3Glyph<'a> {
    pub(crate) glyph: hayro_font::Type3Glyph<'a>,
    pub(crate) state: State<'a>,
    pub(crate) stroke_paint: Paint<'a>,
    pub(crate) in_uncolored: bool,
    pub(crate) in_shape_glyph: bool,
    pub(crate) bbox: Rect,
    pub(crate) parent_resources: Resources<'a>,
    pub(crate) nested: NestedContext<'a>,
}

impl<'a> Type3Glyph<'a> {
    /// Draw the type3 glyph to the given device.
    pub fn interpret(
        &self,
        device: &mut impl Device<'a>,
        transform: Affine,
        glyph_transform: Affine,
        paint: &Paint<'a>,
    ) {
        type3::render_glyph(self, transform, glyph_transform, paint, device);
    }

    /// Return the Unicode text of the glyph, if it can be determined.
    pub fn as_unicode(&self) -> Option<BfString> {
        self.glyph.as_unicode()
    }

    /// Get the original character code that selected this glyph.
    pub fn char_code(&self) -> u32 {
        self.glyph.char_code()
    }

    /// Return the advance width of the glyph.
    pub fn advance_width(&self) -> f32 {
        self.glyph.advance_width()
    }
}

impl CacheKey for Type3Glyph<'_> {
    fn cache_key(&self) -> u128 {
        hash128(&(
            self.glyph.cache_key(),
            self.bbox.cache_key(),
            self.stroke_paint.cache_key(),
            self.in_uncolored,
            self.in_shape_glyph,
        ))
    }
}

impl CacheKey for GlyphIdentifier {
    fn cache_key(&self) -> u128 {
        self.glyph_key()
    }
}

pub(crate) fn get_glyph<'a>(
    font: &Font<'a>,
    glyph: GlyphId,
    char_code: CharCode,
    ctx: &mut Context<'a>,
    resources: &Resources<'a>,
) -> Glyph<'a> {
    match font.glyph(glyph, char_code) {
        FontGlyph::Outline(outline) => Glyph::Outline(outline),
        FontGlyph::Type3(glyph) => Glyph::Type3(Box::new(Type3Glyph {
            stroke_paint: ctx.get_paint(PaintTarget::Stroke),
            in_uncolored: ctx.is_uncolored,
            in_shape_glyph: ctx.shape_paints.is_some(),
            glyph,
            state: ctx.snapshot(),
            bbox: ctx.bbox(),
            parent_resources: resources.clone(),
            nested: ctx.nested(),
        })),
    }
}
