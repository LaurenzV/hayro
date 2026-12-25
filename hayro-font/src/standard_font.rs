use crate::GlyphId;
use crate::ProgramLoader;
use crate::generated::{glyph_names, metrics, standard, symbol, zapf_dings};
use crate::glyph_name::{glyph_name_base, glyph_name_to_unicode, normalized_glyph_name};
use crate::outline::OutlineSource;
use crate::program::FontProgram;
use crate::simple::{SimpleEncoding, Widths};
use crate::{FallbackFontQuery, FontQuery, stretch_factor, strip_subset_prefix};
use hayro_cmap::BfString;
use hayro_syntax::object::dict::keys::{BASE_FONT, FONT_DESC, FONT_WEIGHT, ITALIC_ANGLE, WIDTHS};
use hayro_syntax::object::{Array, Dict, Name};

/// The 14 standard fonts of PDF.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StandardFont {
    /// Helvetica.
    Helvetica,
    /// Helvetica Bold.
    HelveticaBold,
    /// Helvetica Oblique.
    HelveticaOblique,
    /// Helvetica Bold Oblique.
    HelveticaBoldOblique,
    /// Courier.
    Courier,
    /// Courier Bold.
    CourierBold,
    /// Courier Oblique.
    CourierOblique,
    /// Courier Bold Oblique.
    CourierBoldOblique,
    /// Times Roman.
    TimesRoman,
    /// Times Bold.
    TimesBold,
    /// Times Italic.
    TimesItalic,
    /// Times Bold Italic.
    TimesBoldItalic,
    /// Zapf Dingbats.
    ZapfDingBats,
    /// Symbol.
    Symbol,
}

impl StandardFont {
    /// Return the PostScript name of the font.
    pub fn postscript_name(&self) -> &'static str {
        match self {
            Self::Helvetica => "Helvetica",
            Self::HelveticaBold => "Helvetica-Bold",
            Self::HelveticaOblique => "Helvetica-Oblique",
            Self::HelveticaBoldOblique => "Helvetica-BoldOblique",
            Self::Courier => "Courier",
            Self::CourierBold => "Courier-Bold",
            Self::CourierOblique => "Courier-Oblique",
            Self::CourierBoldOblique => "Courier-BoldOblique",
            Self::TimesRoman => "Times-Roman",
            Self::TimesBold => "Times-Bold",
            Self::TimesItalic => "Times-Italic",
            Self::TimesBoldItalic => "Times-BoldItalic",
            Self::ZapfDingBats => "ZapfDingbats",
            Self::Symbol => "Symbol",
        }
    }

    /// Return the embedded substitute font data and its collection index for the standard font.
    #[cfg(feature = "embed-fonts")]
    pub fn font_data(&self) -> (crate::FontData, u32) {
        use std::sync::Arc;

        let data = match self {
            Self::Helvetica => &include_bytes!("../assets/FoxitSans.pfb")[..],
            Self::HelveticaBold => &include_bytes!("../assets/FoxitSansBold.pfb")[..],
            Self::HelveticaOblique => &include_bytes!("../assets/FoxitSansItalic.pfb")[..],
            Self::HelveticaBoldOblique => &include_bytes!("../assets/FoxitSansBoldItalic.pfb")[..],
            Self::Courier => &include_bytes!("../assets/FoxitFixed.pfb")[..],
            Self::CourierBold => &include_bytes!("../assets/FoxitFixedBold.pfb")[..],
            Self::CourierOblique => &include_bytes!("../assets/FoxitFixedItalic.pfb")[..],
            Self::CourierBoldOblique => &include_bytes!("../assets/FoxitFixedBoldItalic.pfb")[..],
            Self::TimesRoman => &include_bytes!("../assets/FoxitSerif.pfb")[..],
            Self::TimesBold => &include_bytes!("../assets/FoxitSerifBold.pfb")[..],
            Self::TimesItalic => &include_bytes!("../assets/FoxitSerifItalic.pfb")[..],
            Self::TimesBoldItalic => &include_bytes!("../assets/FoxitSerifBoldItalic.pfb")[..],
            Self::ZapfDingBats => &include_bytes!("../assets/FoxitDingbats.pfb")[..],
            Self::Symbol => {
                include_bytes!("../assets/FoxitSymbol.pfb")
            }
        };

        (Arc::new(data), 0)
    }

    pub(crate) fn width(&self, name: &str) -> Option<f32> {
        self.metrics_width(name)
            .or_else(|| self.metrics_width(glyph_name_base(name)?))
    }

    fn metrics_width(&self, mut name: &str) -> Option<f32> {
        // <https://github.com/apache/pdfbox/blob/129aafe26548c1ff935af9c55cb40a996186c35f/pdfbox/src/main/java/org/apache/pdfbox/pdmodel/font/PDSimpleFont.java#L340>
        if name == ".notdef" {
            return Some(250.0);
        }

        name = normalized_glyph_name(name);

        match self {
            Self::Helvetica => metrics::HELVETICA.get(name).copied(),
            Self::HelveticaBold => metrics::HELVETICA_BOLD.get(name).copied(),
            Self::HelveticaOblique => metrics::HELVETICA_OBLIQUE.get(name).copied(),
            Self::HelveticaBoldOblique => metrics::HELVETICA_BOLD_OBLIQUE.get(name).copied(),
            Self::Courier => metrics::COURIER.get(name).copied(),
            Self::CourierBold => metrics::COURIER_BOLD.get(name).copied(),
            Self::CourierOblique => metrics::COURIER_OBLIQUE.get(name).copied(),
            Self::CourierBoldOblique => metrics::COURIER_BOLD_OBLIQUE.get(name).copied(),
            Self::TimesRoman => metrics::TIMES_ROMAN.get(name).copied(),
            Self::TimesBold => metrics::TIMES_BOLD.get(name).copied(),
            Self::TimesItalic => metrics::TIMES_ITALIC.get(name).copied(),
            Self::TimesBoldItalic => metrics::TIMES_BOLD_ITALIC.get(name).copied(),
            Self::ZapfDingBats => metrics::ZAPF_DING_BATS.get(name).copied(),
            Self::Symbol => metrics::SYMBOL.get(name).copied(),
        }
    }

    pub(crate) fn from_style(family: StandardFontFamily, is_bold: bool, is_italic: bool) -> Self {
        match (family, is_bold, is_italic) {
            (StandardFontFamily::Helvetica, false, false) => Self::Helvetica,
            (StandardFontFamily::Helvetica, true, false) => Self::HelveticaBold,
            (StandardFontFamily::Helvetica, false, true) => Self::HelveticaOblique,
            (StandardFontFamily::Helvetica, true, true) => Self::HelveticaBoldOblique,
            (StandardFontFamily::Courier, false, false) => Self::Courier,
            (StandardFontFamily::Courier, true, false) => Self::CourierBold,
            (StandardFontFamily::Courier, false, true) => Self::CourierOblique,
            (StandardFontFamily::Courier, true, true) => Self::CourierBoldOblique,
            (StandardFontFamily::Times, false, false) => Self::TimesRoman,
            (StandardFontFamily::Times, true, false) => Self::TimesBold,
            (StandardFontFamily::Times, false, true) => Self::TimesItalic,
            (StandardFontFamily::Times, true, true) => Self::TimesBoldItalic,
        }
    }

    const ALL: [Self; 14] = [
        Self::Helvetica,
        Self::HelveticaBold,
        Self::HelveticaOblique,
        Self::HelveticaBoldOblique,
        Self::Courier,
        Self::CourierBold,
        Self::CourierOblique,
        Self::CourierBoldOblique,
        Self::TimesRoman,
        Self::TimesBold,
        Self::TimesItalic,
        Self::TimesBoldItalic,
        Self::ZapfDingBats,
        Self::Symbol,
    ];

    fn code_to_name(&self, code: u8) -> Option<&'static str> {
        match self {
            Self::Symbol => symbol::get(code),
            Self::ZapfDingBats => zapf_dings::get(code),
            _ => standard::get(code),
        }
    }
}

#[derive(Debug)]
pub(crate) struct StandardKind {
    base_font: StandardFont,
    program: Option<FontProgram>,
    encoding: SimpleEncoding,
    widths: Widths,
    fallback: bool,
    code_to_glyph: Box<[GlyphId; 256]>,
}

impl StandardKind {
    pub(crate) fn new(dict: &Dict<'_>, loader: &ProgramLoader<'_>) -> Option<Self> {
        let descriptor = dict.get::<Dict<'_>>(FONT_DESC).unwrap_or_default();
        let (font, kind) = select_standard_font(dict, &descriptor)?;
        Self::new_with_standard(dict, font, kind != StandardMatch::Exact, loader)
    }

    pub(crate) fn substitute(dict: &Dict<'_>, loader: &ProgramLoader<'_>) -> Option<Self> {
        // TODO: Actually use fallback fonts
        let descriptor = dict.get::<Dict<'_>>(FONT_DESC).unwrap_or_default();
        let widths = dict.get::<Array<'_>>(WIDTHS);
        let query = FallbackFontQuery::new(
            dict,
            &descriptor,
            widths.iter().flat_map(|w| w.iter::<f32>()),
            None,
        );

        Self::new_with_standard(dict, query.pick_standard_font(), true, loader)
    }

    pub(crate) fn new_with_standard(
        dict: &Dict<'_>,
        base_font: StandardFont,
        fallback: bool,
        loader: &ProgramLoader<'_>,
    ) -> Option<Self> {
        let descriptor = dict.get::<Dict<'_>>(FONT_DESC).unwrap_or_default();
        let widths = Widths::new(dict, &descriptor)?;

        let mut encoding = SimpleEncoding::new(dict);

        // See PDFJS-16464: Ignore encodings for non-embedded Type1 symbol fonts.
        if matches!(base_font, StandardFont::Symbol | StandardFont::ZapfDingBats) {
            encoding = encoding.with_builtin_base();
        }

        let program = loader.resolve(&FontQuery::Standard(base_font));

        let mut kind = Self {
            base_font,
            program,
            widths,
            code_to_glyph: Box::new([GlyphId::NOTDEF; 256]),
            fallback,
            encoding,
        };
        kind.code_to_glyph = Box::new(std::array::from_fn(|code| kind.lookup_glyph(code as u8)));

        Some(kind)
    }

    pub(crate) fn source(&self) -> OutlineSource {
        self.program.clone().map_or(
            OutlineSource::Standard(self.base_font),
            OutlineSource::Program,
        )
    }

    pub(crate) fn map_code(&self, code: u8) -> GlyphId {
        self.code_to_glyph[code as usize]
    }

    pub(crate) fn glyph_stretch(&self, glyph: GlyphId, code: u8) -> f64 {
        let standard_width = || {
            self.code_to_ps_name(code)
                .and_then(|name| self.base_font.width(name))
        };
        let actual = self
            .program
            .as_ref()
            .and_then(|p| p.advance_width(glyph))
            .or_else(standard_width);
        // Viewers ignore `Widths` for recognised standard fonts, so only substitutes use it.
        let expected = if self.fallback {
            self.widths.explicit(code)
        } else {
            standard_width()
        };

        match (expected, actual) {
            (Some(expected), Some(actual)) => stretch_factor(expected, actual),
            _ => 1.0,
        }
    }

    pub(crate) fn glyph_width(&self, code: u8) -> Option<f32> {
        self.widths.get(code).or_else(|| {
            self.code_to_ps_name(code)
                .and_then(|c| self.base_font.width(c))
        })
    }

    pub(crate) fn char_code_to_unicode(&self, code: u8) -> Option<BfString> {
        let is_zapf_dingbats = matches!(self.base_font, StandardFont::ZapfDingBats);
        self.code_to_ps_name(code)
            .and_then(|name| glyph_name_to_unicode(name, is_zapf_dingbats))
    }

    fn lookup_glyph(&self, code: u8) -> GlyphId {
        let Some(program) = &self.program else {
            return GlyphId::NOTDEF;
        };

        let glyph_by_name = |name: &str| {
            program.glyph_by_name(name).or_else(|| {
                glyph_names::get(name)
                    .and_then(|c| c.chars().next())
                    .and_then(|c| program.cmap_glyph(c))
            })
        };

        self.code_to_ps_name(code)
            .and_then(|name| {
                glyph_by_name(name)
                    .or_else(|| program.glyph_by_name(normalized_glyph_name(name)))
                    .or_else(|| glyph_by_name(glyph_name_base(name)?))
            })
            .unwrap_or(GlyphId::NOTDEF)
    }

    fn code_to_ps_name(&self, code: u8) -> Option<&str> {
        self.encoding
            .glyph_name(code, || self.base_font.code_to_name(code))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum StandardMatch {
    Exact,
    Family,
    Generic,
}

pub(crate) enum StandardFontFamily {
    Helvetica,
    Courier,
    Times,
}

pub(crate) fn select_standard_font(
    dict: &Dict<'_>,
    descriptor: &Dict<'_>,
) -> Option<(StandardFont, StandardMatch)> {
    let base_font = dict.get::<Name<'_>>(BASE_FONT)?;
    let name = strip_subset_prefix(base_font.as_str());

    if let Some(font) = StandardFont::ALL
        .into_iter()
        .find(|font| font.postscript_name() == name)
    {
        return Some((font, StandardMatch::Exact));
    }

    let lower = name.to_ascii_lowercase();
    let (is_bold, is_italic) = style_from_name_and_descriptor(name, descriptor);

    let (family, kind) = if lower.contains("helvetica") {
        (Some(StandardFontFamily::Helvetica), StandardMatch::Exact)
    } else if lower.contains("arial") {
        (Some(StandardFontFamily::Helvetica), StandardMatch::Family)
    } else if lower.contains("courier") {
        (Some(StandardFontFamily::Courier), StandardMatch::Exact)
    } else if lower.contains("mono") {
        (Some(StandardFontFamily::Courier), StandardMatch::Generic)
    } else if lower.contains("sans") {
        (Some(StandardFontFamily::Helvetica), StandardMatch::Generic)
    } else if lower.contains("times") {
        (Some(StandardFontFamily::Times), StandardMatch::Exact)
    } else if lower.contains("serif") {
        (Some(StandardFontFamily::Times), StandardMatch::Generic)
    } else if lower.contains("zapfdingbats") || lower.contains("dingbats") {
        return Some((StandardFont::ZapfDingBats, StandardMatch::Generic));
    } else {
        (None, StandardMatch::Generic)
    };

    Some((StandardFont::from_style(family?, is_bold, is_italic), kind))
}

pub(crate) fn style_from_name_and_descriptor(name: &str, descriptor: &Dict<'_>) -> (bool, bool) {
    let lower = name.to_ascii_lowercase();
    let is_bold = descriptor.get::<u32>(FONT_WEIGHT).is_some_and(|w| w >= 700)
        || ["bold", "demi", "black", "heavy"]
            .iter()
            .any(|weight| lower.contains(weight));
    let is_italic = descriptor
        .get::<f32>(ITALIC_ANGLE)
        .is_some_and(|a| a != 0.0)
        || lower.contains("italic")
        || lower.contains("oblique");

    (is_bold, is_italic)
}

#[cfg(test)]
mod tests {
    use super::StandardFont;

    #[test]
    fn suffixed_glyph_name_width() {
        let font = StandardFont::Helvetica;

        assert_eq!(font.width("h.smcp"), Some(556.0));
        assert_eq!(font.width("h.smcp"), font.width("h"));
        assert_eq!(font.width(".notdef"), Some(250.0));
        assert_eq!(font.width("unknown.alt"), None);
    }
}
