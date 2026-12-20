//! Interacting with the different kinds of PDF fonts.

use crate::context::{Context, NestedContext};
use crate::device::Device;
use crate::interpret::state::{PaintState, State};
use crate::util::hash128;
use crate::{CacheKey, Placement};
use hayro_cmap::{BfString, WritingMode};
use hayro_syntax::object::Stream;
use hayro_syntax::page::Resources;
use kurbo::{Affine, Vec2};
use std::ops::Deref;

mod type3;

pub use hayro_font::{
    CharCode, FallbackFontQuery, Font, FontData, FontQuery, FontStretch, GlyphId, GlyphIdentifier,
    HintingCache, OutlineFontData, OutlineGlyph, StandardFont,
};
pub(crate) use hayro_font::{FontCache, FontGlyph, UNITS_PER_EM};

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

/// The position of a glyph shown by a text-showing operator.
#[derive(Clone, Copy, Debug)]
pub struct PositionedGlyph {
    pub(crate) char_code: CharCode,
    pub(crate) glyph_id: GlyphId,
    pub(crate) transform: Affine,
    pub(crate) advance: Vec2,
}

impl PositionedGlyph {
    /// Return the character code that selected the glyph.
    pub fn char_code(&self) -> CharCode {
        self.char_code
    }

    /// Return the ID of the glyph in its font.
    pub fn glyph_id(&self) -> GlyphId {
        self.glyph_id
    }

    /// Return the transform from glyph space, with 1000 units per em, to user space.
    pub fn transform(&self) -> Affine {
        self.transform
    }

    /// Return the displacement in text space that is applied after the glyph.
    pub fn advance(&self) -> Vec2 {
        self.advance
    }
}

/// A glyph and its transform within a [`GlyphRun`].
pub struct RunGlyph<'a> {
    pub(crate) glyph: Glyph<'a>,
    pub(crate) transform: Affine,
}

impl RunGlyph<'_> {
    /// Return the transform from glyph space to user space.
    pub fn transform(&self) -> Affine {
        self.transform
    }
}

impl<'a> Deref for RunGlyph<'a> {
    type Target = Glyph<'a>;

    fn deref(&self) -> &Self::Target {
        &self.glyph
    }
}

/// A fully materialized run of positioned glyphs.
pub struct GlyphRun<'run, 'a> {
    pub(crate) glyphs: &'run [RunGlyph<'a>],
    pub(crate) writing_mode: WritingMode,
    pub(crate) placement: Placement,
}

impl<'run, 'a> GlyphRun<'run, 'a> {
    /// Return the glyphs in the run.
    pub fn glyphs(&self) -> &'run [RunGlyph<'a>] {
        self.glyphs
    }

    /// Return the writing mode of the font the run was shown with.
    pub fn writing_mode(&self) -> WritingMode {
        self.writing_mode
    }

    /// Return the placement to interpret the Type 3 glyphs of the run with.
    pub fn placement(&self) -> Placement {
        self.placement
    }
}

/// A type3 glyph.
#[derive(Clone)]
pub struct Type3Glyph<'a> {
    pub(crate) glyph: hayro_font::Type3Glyph<'a>,
    pub(crate) state: State<'a>,
    pub(crate) transform: Affine,
    pub(crate) root_transform: Affine,
    pub(crate) in_uncolored: bool,
    pub(crate) in_shape_glyph: bool,
    pub(crate) parent_resources: Resources<'a>,
    pub(crate) nested: NestedContext<'a>,
}

impl<'a> Type3Glyph<'a> {
    /// Interpret the glyph description, placed where the glyph was shown.
    pub fn interpret(&self, device: &mut impl Device<'a>) {
        type3::interpret_glyph(self, device);
    }

    /// Return the content stream of the glyph description.
    pub fn raw(&self) -> Option<&Stream<'a>> {
        self.glyph.program()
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

    pub(crate) fn new(
        glyph: hayro_font::Type3Glyph<'a>,
        transform: Affine,
        ctx: &Context<'a>,
        resources: &Resources<'a>,
    ) -> Self {
        Self {
            glyph,
            root_transform: ctx.root_transform(),
            in_uncolored: ctx.is_uncolored,
            in_shape_glyph: ctx.is_shape_glyph,
            state: ctx.snapshot(),
            transform,
            parent_resources: resources.clone(),
            nested: ctx.nested(),
        }
    }
}

impl CacheKey for Type3Glyph<'_> {
    fn cache_key(&self) -> u128 {
        let paint_key =
            |paint: &PaintState<'_>| paint.to_paint(paint.alpha, self.root_transform).cache_key();

        hash128(&(
            self.glyph.cache_key(),
            self.state.ctm.cache_key(),
            self.transform.cache_key(),
            paint_key(&self.state.fill),
            paint_key(&self.state.stroke),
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
