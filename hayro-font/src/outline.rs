use crate::cid::Type0Font;
use crate::program::FontProgram;
use crate::standard_font::StandardFont;
use crate::true_type::TrueTypeFont;
use crate::type1::Type1Font;
use crate::{CharCode, GlyphId};
use hayro_cmap::BfString;
use kurbo::Vec2;
use std::rc::Rc;

/// The data and metadata of an outline font.
#[derive(Clone)]
pub struct OutlineFontData {
    /// The raw font bytes.
    pub data: crate::FontData,
    /// A key that identifies the font data.
    pub cache_key: u128,
    /// The PostScript name.
    pub postscript_name: Option<String>,
    /// The font weight.
    pub weight: Option<u32>,
    /// Whether the font is italic.
    pub is_italic: bool,
    /// Whether the font is serif.
    pub is_serif: bool,
    /// Whether the font is monospace.
    pub is_monospace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OutlineSource {
    Program(FontProgram),
    Standard(StandardFont),
}

#[derive(Debug, Clone)]
pub(crate) enum OutlineFont {
    Type1(Rc<Type1Font>),
    TrueType(Rc<TrueTypeFont>),
    Type0(Rc<Type0Font>),
}

impl OutlineFont {
    pub(crate) fn map_code(&self, code: CharCode) -> GlyphId {
        match self {
            Self::Type1(t) => t.map_code(code.as_u8()),
            Self::TrueType(t) => t.map_code(code.as_u8()),
            Self::Type0(t) => t.map_code(code),
        }
    }

    pub(crate) fn glyph_stretch(&self, glyph: GlyphId, code: CharCode) -> f64 {
        match self {
            Self::Type1(t) => t.glyph_stretch(glyph, code.as_u8()),
            Self::TrueType(t) => t.glyph_stretch(glyph, code.as_u8()),
            Self::Type0(t) => t.glyph_stretch(glyph, code),
        }
    }

    pub(crate) fn code_advance(&self, code: CharCode) -> Vec2 {
        match self {
            Self::Type0(t) => t.code_advance(code),
            _ => Vec2::new(self.advance_width(code).unwrap_or(0.0) as f64, 0.0),
        }
    }

    pub(crate) fn advance_width(&self, code: CharCode) -> Option<f32> {
        match self {
            Self::Type1(t) => t.glyph_width(code.as_u8()),
            Self::TrueType(t) => Some(t.glyph_width(code.as_u8())),
            Self::Type0(t) => Some(t.code_advance(code).x as f32),
        }
    }

    pub(crate) fn origin_displacement(&self, code: CharCode) -> Vec2 {
        match self {
            Self::Type0(t) => t.origin_displacement(code),
            Self::Type1(_) | Self::TrueType(_) => Vec2::default(),
        }
    }

    pub(crate) fn read_code(&self, bytes: &[u8], offset: usize) -> CharCode {
        match self {
            Self::Type0(t) => t.read_code(bytes, offset),
            Self::Type1(_) | Self::TrueType(_) => CharCode::single_byte(bytes[offset]),
        }
    }

    pub(crate) fn is_horizontal(&self) -> bool {
        match self {
            Self::Type0(t) => t.is_horizontal(),
            Self::Type1(_) | Self::TrueType(_) => true,
        }
    }

    pub(crate) fn source(&self) -> OutlineSource {
        match self {
            Self::Type1(t) => t.source(),
            Self::TrueType(t) => t.source(),
            Self::Type0(t) => OutlineSource::Program(t.program()),
        }
    }

    // Standard fonts have an empty `.notdef`, but their substitutes might not.
    pub(crate) fn hides_notdef(&self) -> bool {
        match self {
            Self::Type1(t) => t.is_standard(),
            Self::TrueType(t) => t.is_standard(),
            Self::Type0(_) => false,
        }
    }

    pub(crate) fn char_code_to_unicode(&self, char_code: CharCode) -> Option<BfString> {
        match self {
            Self::Type1(t) => t.char_code_to_unicode(char_code.value),
            Self::TrueType(t) => t.char_code_to_unicode(char_code.value),
            Self::Type0(t) => t.char_code_to_unicode(char_code),
        }
    }

    pub(crate) fn font_data(&self) -> Option<OutlineFontData> {
        let OutlineSource::Program(program) = self.source() else {
            return None;
        };
        let cache_key = program.content_hash();

        match self {
            Self::Type1(_) => None,
            Self::TrueType(t) => t.font_data(cache_key),
            Self::Type0(t) => Some(OutlineFontData {
                data: t.font_data()?,
                cache_key,
                postscript_name: t.postscript_name().map(|s| s.to_string()),
                weight: t.weight(),
                is_italic: t.is_italic(),
                is_serif: t.is_serif(),
                is_monospace: t.is_monospace(),
            }),
        }
    }
}
