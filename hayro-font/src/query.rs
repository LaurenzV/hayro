use crate::StandardFont;
use crate::font_name;
use crate::standard_font::{StandardFontFamily, style_from_name_and_descriptor};
use bitflags::bitflags;
use hayro_cmap::CharacterCollection;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::dict::names::*;
use hayro_syntax::object::{self, Dict, Name};

/// A query for a font.
#[derive(Hash)]
pub enum FontQuery {
    /// A query for one of the 14 PDF standard fonts.
    Standard(StandardFont),
    /// A query for a font that is not embedded in the PDF file.
    Fallback(FallbackFontQuery),
}

/// A query for a font with specific properties.
#[derive(Debug, Clone, Hash)]
pub struct FallbackFontQuery {
    /// The postscript name of the font.
    pub post_script_name: Option<String>,
    /// The name of the font.
    pub font_name: Option<String>,
    /// The family of the font.
    pub font_family: Option<String>,
    /// The stretch of the font.
    pub font_stretch: FontStretch,
    /// The weight of the font.
    pub font_weight: u32,
    /// Whether the font is monospaced.
    pub is_fixed_pitch: bool,
    /// Whether the font is serif.
    pub is_serif: bool,
    /// Whether the font is italic.
    pub is_italic: bool,
    /// Whether the font is bold.
    pub is_bold: bool,
    /// Whether the font is small cap.
    pub is_small_cap: bool,
    /// The character collection of a CID font.
    pub character_collection: Option<CharacterCollection>,
}

impl FallbackFontQuery {
    /// Return the standard font that best matches the query.
    pub fn pick_standard_font(&self) -> StandardFont {
        let family = if self.is_fixed_pitch {
            StandardFontFamily::Courier
        } else if !self.is_serif {
            StandardFontFamily::Helvetica
        } else {
            StandardFontFamily::Times
        };

        StandardFont::from_style(family, self.is_bold, self.is_italic)
    }

    pub(crate) fn new(
        dict: &Dict<'_>,
        descriptor: &Dict<'_>,
        widths: impl IntoIterator<Item = f32>,
        character_collection: Option<CharacterCollection>,
    ) -> Self {
        let post_script_name = dict.get::<Name<'_>>(BASE_FONT).map(|n| font_name(&n));
        let flags = FontFlags::from_descriptor(descriptor);
        let (is_bold, is_italic) =
            style_from_name_and_descriptor(post_script_name.as_deref().unwrap_or(""), descriptor);

        Self {
            font_name: descriptor.get::<Name<'_>>(FONT_NAME).map(|n| font_name(&n)),
            font_family: descriptor
                .get::<object::String<'_>>(FONT_FAMILY)
                .map(|s| String::from_utf8_lossy(&s).into_owned()),
            font_stretch: descriptor
                .get::<Name<'_>>(FONT_STRETCH)
                .map(|n| FontStretch::from_name(&n))
                .unwrap_or_default(),
            font_weight: descriptor.get::<u32>(FONT_WEIGHT).unwrap_or(400),
            is_fixed_pitch: flags.contains(FontFlags::FIXED_PITCH) && has_uniform_widths(widths),
            is_serif: flags.contains(FontFlags::SERIF),
            is_italic: is_italic || flags.contains(FontFlags::ITALIC),
            is_bold,
            is_small_cap: flags.contains(FontFlags::SMALL_CAP),
            post_script_name,
            character_collection,
        }
    }
}

impl Default for FallbackFontQuery {
    fn default() -> Self {
        Self {
            post_script_name: None,
            font_name: None,
            font_family: None,
            font_stretch: FontStretch::default(),
            font_weight: 400,
            is_fixed_pitch: false,
            is_serif: false,
            is_italic: false,
            is_bold: false,
            is_small_cap: false,
            character_collection: None,
        }
    }
}

/// The font stretch.
#[derive(Debug, Copy, Clone, Hash, Default)]
pub enum FontStretch {
    /// Normal.
    #[default]
    Normal,
    /// Ultra condensed.
    UltraCondensed,
    /// Extra condensed.
    ExtraCondensed,
    /// Condensed.
    Condensed,
    /// Semi condensed.
    SemiCondensed,
    /// Semi expanded.
    SemiExpanded,
    /// Expanded.
    Expanded,
    /// Extra expanded.
    ExtraExpanded,
    /// Ultra expanded.
    UltraExpanded,
}

impl FontStretch {
    fn from_name(name: &[u8]) -> Self {
        match name {
            ULTRA_CONDENSED => Self::UltraCondensed,
            EXTRA_CONDENSED => Self::ExtraCondensed,
            CONDENSED => Self::Condensed,
            SEMI_CONDENSED => Self::SemiCondensed,
            SEMI_EXPANDED => Self::SemiExpanded,
            EXPANDED => Self::Expanded,
            EXTRA_EXPANDED => Self::ExtraExpanded,
            ULTRA_EXPANDED => Self::UltraExpanded,
            _ => Self::Normal,
        }
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct FontFlags: u32 {
        const FIXED_PITCH = 1 << 0;
        const SERIF = 1 << 1;
        const SYMBOLIC = 1 << 2;
        const SCRIPT = 1 << 3;
        const NON_SYMBOLIC = 1 << 5;
        const ITALIC = 1 << 6;
        const ALL_CAP = 1 << 16;
        const SMALL_CAP = 1 << 17;
        const FORCE_BOLD = 1 << 18;
    }
}

impl FontFlags {
    pub(crate) fn from_descriptor(descriptor: &Dict<'_>) -> Self {
        descriptor
            .get::<u32>(FLAGS)
            .map_or(Self::empty(), Self::from_bits_truncate)
    }
}

// Some files set the flag on proportional fonts, which their widths contradict.
fn has_uniform_widths(widths: impl IntoIterator<Item = f32>) -> bool {
    let mut widths = widths.into_iter().filter(|w| *w != 0.0);
    let first = widths.next();
    widths.all(|w| Some(w) == first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hayro_syntax::object::FromBytes;

    #[test]
    fn font_family() {
        let descriptor = Dict::from_bytes(b"<< /FontFamily (Times) >>").unwrap();
        let query = FallbackFontQuery::new(&descriptor, &descriptor, [], None);

        assert_eq!(query.font_family.as_deref(), Some("Times"));
    }
}
