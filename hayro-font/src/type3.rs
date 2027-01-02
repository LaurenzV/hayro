use crate::GlyphId;
use crate::glyph_name::glyph_name_to_unicode;
use crate::simple::{SimpleEncoding, Widths, non_nul_to_unicode};
use crate::util::hash128;
use crate::{CMapResolverFn, UNITS_PER_EM, read_to_unicode};
use hayro_cmap::{BfString, CMap};
use hayro_syntax::object::dict::keys::{CHAR_PROCS, FONT_MATRIX, RESOURCES};
use hayro_syntax::object::{Dict, Name, Stream};
use hayro_syntax::page::Resources;
use kurbo::Affine;
use std::rc::Rc;

/// A glyph of a Type 3 font, defined by a content stream of the font.
#[derive(Clone, Debug)]
pub struct Type3Glyph<'a> {
    font: Rc<Type3Font<'a>>,
    id: GlyphId,
    char_code: u32,
}

impl<'a> Type3Glyph<'a> {
    /// Return the content stream that draws the glyph.
    pub fn program(&self) -> Option<&Stream<'a>> {
        self.font.glyph_program(self.id)
    }

    /// Return the font of the glyph.
    pub fn font(&self) -> &Type3Font<'a> {
        &self.font
    }

    /// Returns the Unicode code point for this glyph, if available.
    pub fn as_unicode(&self) -> Option<BfString> {
        self.font.char_code_to_unicode(self.char_code)
    }

    /// Get the glyph ID within the font.
    pub fn glyph_id(&self) -> GlyphId {
        self.id
    }

    /// Get the original character code that selected this glyph.
    pub fn char_code(&self) -> u32 {
        self.char_code
    }

    /// Get the advance width for this glyph, scaled to [`UNITS_PER_EM`].
    pub fn advance_width(&self) -> f32 {
        self.font.glyph_width(self.char_code)
    }

    /// Return the cache key of the glyph.
    pub fn cache_key(&self) -> u128 {
        hash128(&(self.font.cache_key(), self.id))
    }

    pub(crate) fn new(font: Rc<Type3Font<'a>>, id: GlyphId, char_code: u32) -> Self {
        Self {
            font,
            id,
            char_code,
        }
    }
}

/// A Type 3 font.
#[derive(Debug)]
pub struct Type3Font<'a> {
    widths: Widths,
    encoding: SimpleEncoding,
    dict: Dict<'a>,
    resources: Option<Resources<'a>>,
    char_procs: Vec<(Name<'a>, Stream<'a>)>,
    matrix: Affine,
    to_unicode: Option<CMap>,
}

impl<'a> Type3Font<'a> {
    /// Return the font matrix.
    pub fn matrix(&self) -> Affine {
        self.matrix
    }

    /// Return the resources of the font.
    pub fn resources(&self) -> Option<&Resources<'a>> {
        self.resources.as_ref()
    }

    pub(crate) fn new(dict: &Dict<'a>, cmap_resolver: &CMapResolverFn) -> Option<Self> {
        let encoding = SimpleEncoding::new(dict);
        let widths = Widths::new(dict, dict)?;

        let matrix = Affine::new(
            dict.get::<[f64; 6]>(FONT_MATRIX)
                .unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]),
        );

        let procs = dict.get::<Dict<'_>>(CHAR_PROCS).unwrap_or_default();
        let mut char_procs = procs
            .keys()
            .filter_map(|name| procs.get::<Stream<'_>>(&name).map(|stream| (name, stream)))
            .collect::<Vec<_>>();
        // Glyph IDs are indices into `char_procs` plus one, keeping 0 for `.notdef`.
        char_procs.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));

        let to_unicode = read_to_unicode(dict, cmap_resolver);

        Some(Self {
            encoding,
            char_procs,
            widths,
            matrix,
            dict: dict.clone(),
            resources: dict.get(RESOURCES).map(Resources::new),
            to_unicode,
        })
    }

    pub(crate) fn glyph_width(&self, code: u32) -> f32 {
        let w = u8::try_from(code)
            .ok()
            .and_then(|code| self.widths.explicit(code))
            .unwrap_or(self.widths.missing());
        (w * self.matrix.as_coeffs()[0] as f32) * UNITS_PER_EM
    }

    pub(crate) fn map_code(&self, code: u8) -> GlyphId {
        self.code_to_ps_name(code)
            .and_then(|name| {
                let index = self
                    .char_procs
                    .binary_search_by(|(n, _)| n.as_ref().cmp(name))
                    .ok()?;
                Some(GlyphId::new(index as u32 + 1))
            })
            .unwrap_or(GlyphId::NOTDEF)
    }

    fn glyph_program(&self, glyph: GlyphId) -> Option<&Stream<'a>> {
        let (_, program) = self
            .char_procs
            .get((glyph.to_u32() as usize).checked_sub(1)?)?;
        Some(program)
    }

    fn char_code_to_unicode(&self, char_code: u32) -> Option<BfString> {
        non_nul_to_unicode(self.to_unicode.as_ref(), char_code).or_else(|| {
            let code = u8::try_from(char_code).ok()?;
            self.code_to_ps_name(code)
                .and_then(|name| str::from_utf8(name).ok())
                .and_then(|name| glyph_name_to_unicode(name, false))
                .or_else(|| {
                    self.encoding
                        .base_name_for_difference(code)
                        .and_then(|name| glyph_name_to_unicode(name, false))
                })
        })
    }

    fn cache_key(&self) -> u128 {
        hash128(&self.dict)
    }

    fn code_to_ps_name(&self, code: u8) -> Option<&[u8]> {
        self.encoding
            .glyph_name_bytes(code, || (code == 0).then_some(".notdef"))
    }
}

#[cfg(test)]
mod tests {
    use super::Type3Font;
    use crate::CMapResolverFn;
    use hayro_syntax::Pdf;
    use hayro_syntax::object::dict::keys::FONT;
    use hayro_syntax::object::{Dict, ObjectIdentifier};
    use hayro_test_support::PdfBuilder;
    use std::sync::Arc;

    #[test]
    fn glyph_names_that_are_not_utf8() {
        let builder = PdfBuilder::new()
            .page(
                "/Font << /Encoding << /Differences [1 /#E4 /#F6] >> \
                 /CharProcs << /#E4 4 0 R /#F6 5 0 R >> >>",
            )
            .stream(4, "", "")
            .stream(5, "", "");
        let pdf = Pdf::new(builder.build()).unwrap();
        let dict = pdf.page(0).unwrap().raw().get::<Dict<'_>>(FONT).unwrap();
        let no_cmap: CMapResolverFn = Arc::new(|_| None);
        let font = Type3Font::new(&dict, &no_cmap).unwrap();
        let program = |code| font.glyph_program(font.map_code(code)).unwrap().obj_id();

        assert_eq!(program(1), Some(ObjectIdentifier::new(4, 0)));
        assert_eq!(program(2), Some(ObjectIdentifier::new(5, 0)));
    }

    #[test]
    fn differences_fall_back_to_base_encoding_for_unicode() {
        use hayro_cmap::BfString;

        let no_cmap: CMapResolverFn = Arc::new(|_| None);

        let with_base = PdfBuilder::new().page(
            "/Font << /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /B8 66 /C] >> >>",
        );
        let pdf = Pdf::new(with_base.build()).unwrap();
        let dict = pdf.page(0).unwrap().raw().get::<Dict<'_>>(FONT).unwrap();
        let font = Type3Font::new(&dict, &no_cmap).unwrap();

        assert_eq!(font.char_code_to_unicode(65), Some(BfString::Char('A')));
        assert_eq!(font.char_code_to_unicode(66), Some(BfString::Char('C')));

        let builtin = PdfBuilder::new().page("/Font << /Encoding << /Differences [65 /B8] >> >>");
        let pdf = Pdf::new(builtin.build()).unwrap();
        let dict = pdf.page(0).unwrap().raw().get::<Dict<'_>>(FONT).unwrap();
        let font = Type3Font::new(&dict, &no_cmap).unwrap();

        assert_eq!(font.char_code_to_unicode(65), None);
    }
}
