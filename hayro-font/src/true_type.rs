use crate::FontLoader;
use crate::GlyphId;
use crate::generated::{glyph_names, mac_os_roman, mac_roman};
use crate::glyph_name::{glyph_name_to_unicode, unicode_from_name};
use crate::outline::{OutlineFontData, OutlineSource};
use crate::program::{CmapPlatform, CmapSubtable, FontProgram, ProgramKind};
use crate::query::FontFlags;
use crate::simple::{Encoding, SimpleEncoding, Widths};
use crate::standard_font::{StandardFont, StandardKind, select_standard_font};
use crate::{read_to_unicode, strip_subset_prefix};
use hayro_cmap::{BfString, CMap};
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;

#[derive(Debug)]
pub(crate) struct TrueTypeFont {
    kind: Kind,
    to_unicode: Option<CMap>,
}

impl TrueTypeFont {
    pub(crate) fn new(dict: &Dict<'_>, loader: &FontLoader<'_>) -> Option<Self> {
        let to_unicode = read_to_unicode(dict, loader.cmap_resolver);
        let kind = match EmbeddedKind::new(dict, loader) {
            Some(embedded) => Kind::Embedded(embedded),
            None => Kind::Standard(
                StandardKind::new(dict, &loader.programs)
                    .or_else(|| StandardKind::substitute(dict, &loader.programs))?,
            ),
        };

        Some(Self { kind, to_unicode })
    }

    pub(crate) fn source(&self) -> OutlineSource {
        match &self.kind {
            Kind::Embedded(e) => OutlineSource::Program(e.base_font.clone()),
            Kind::Standard(s) => s.source(),
        }
    }

    pub(crate) fn is_standard(&self) -> bool {
        matches!(self.kind, Kind::Standard(_))
    }

    pub(crate) fn glyph_stretch(&self, glyph: GlyphId, code: u8) -> f64 {
        match &self.kind {
            Kind::Embedded(_) => 1.0,
            Kind::Standard(s) => s.glyph_stretch(glyph, code),
        }
    }

    pub(crate) fn font_data(&self, cache_key: u128) -> Option<OutlineFontData> {
        let Kind::Embedded(e) = &self.kind else {
            return None;
        };
        let flags = e.font_flags;

        Some(OutlineFontData {
            data: e.base_font.data().clone(),
            cache_key,
            postscript_name: e.postscript_name.clone(),
            weight: e.base_font.weight(),
            is_italic: flags.contains(FontFlags::ITALIC) || e.base_font.is_italic(),
            is_serif: flags.contains(FontFlags::SERIF),
            is_monospace: flags.contains(FontFlags::FIXED_PITCH) || e.base_font.is_monospace(),
        })
    }

    pub(crate) fn map_code(&self, code: u8) -> GlyphId {
        match &self.kind {
            Kind::Embedded(e) => e.map_code(code),
            Kind::Standard(s) => s.map_code(code),
        }
    }

    pub(crate) fn glyph_width(&self, code: u8) -> f32 {
        match &self.kind {
            Kind::Embedded(e) => e.glyph_width(code),
            Kind::Standard(s) => s.glyph_width(code).unwrap_or(0.0),
        }
    }

    pub(crate) fn char_code_to_unicode(&self, code: u32) -> Option<BfString> {
        self.to_unicode
            .as_ref()
            .and_then(|to_unicode| to_unicode.lookup_bf_string(code))
            .or_else(|| match &self.kind {
                Kind::Embedded(e) => e.char_code_to_unicode(code as u8),
                Kind::Standard(s) => s.char_code_to_unicode(code as u8),
            })
    }
}

#[derive(Debug)]
enum Kind {
    Embedded(EmbeddedKind),
    Standard(StandardKind),
}

#[derive(Debug)]
struct EmbeddedKind {
    base_font: FontProgram,
    widths: Widths,
    font_flags: FontFlags,
    encoding: SimpleEncoding,
    code_to_glyph: Box<[GlyphId; 256]>,
    postscript_name: Option<String>,
    is_zapf_dingbats: bool,
}

impl EmbeddedKind {
    fn new(dict: &Dict<'_>, loader: &FontLoader<'_>) -> Option<Self> {
        let descriptor = dict.get::<Dict<'_>>(FONT_DESC).unwrap_or_default();

        let font_flags = FontFlags::from_descriptor(&descriptor);

        let widths = Widths::new(dict, &descriptor)?;
        let encoding = SimpleEncoding::new(dict);
        let base_font = descriptor
            .get::<Stream<'_>>(FONT_FILE2)
            .and_then(|stream| loader.programs.load(&stream))
            .filter(|program| program.kind() == ProgramKind::Sfnt)?;

        let postscript_name = dict
            .get::<Name<'_>>(BASE_FONT)
            .map(|n| strip_subset_prefix(n.as_str()).to_string());
        let is_zapf_dingbats = matches!(
            select_standard_font(dict, &descriptor),
            Some((StandardFont::ZapfDingBats, _))
        );

        let mut kind = Self {
            base_font,
            widths,
            font_flags,
            encoding,
            code_to_glyph: Box::new([GlyphId::NOTDEF; 256]),
            postscript_name,
            is_zapf_dingbats,
        };
        let base_font = kind.base_font.clone();
        let subtables = base_font.cmap_subtables();
        kind.code_to_glyph = Box::new(std::array::from_fn(|code| {
            kind.lookup_glyph(code as u8, &subtables)
        }));

        Some(kind)
    }

    fn is_non_symbolic(&self) -> bool {
        self.font_flags.contains(FontFlags::NON_SYMBOLIC)
    }

    fn code_to_name(&self, code: u8) -> Option<&str> {
        self.encoding
            .glyph_name(code, || None)
            // Fall back to StandardEncoding when there is no base encoding (PDFJS-6410).
            .or_else(|| Encoding::Standard.map_code(code))
    }

    fn map_code(&self, code: u8) -> GlyphId {
        self.code_to_glyph[code as usize]
    }

    fn char_code_to_unicode(&self, code: u8) -> Option<BfString> {
        // Symbolic fonts select glyphs by code, so the encoding's names need not match the glyph.
        if self.encoding.is_builtin()
            && !self.is_non_symbolic()
            && let Some(unicode) = self
                .base_font
                .glyph_name(self.map_code(code))
                .and_then(|name| glyph_name_to_unicode(&name, self.is_zapf_dingbats))
        {
            return Some(unicode);
        }

        self.code_to_name(code)
            .and_then(|name| glyph_name_to_unicode(name, self.is_zapf_dingbats))
    }

    fn lookup_glyph(&self, code: u8, subtables: &[CmapSubtable<'_>]) -> GlyphId {
        // Some PDFs mistakenly embed an OpenType font with CFF outlines.
        if self.base_font.has_cff_outlines() {
            return self
                .code_to_name(code)
                .and_then(|name| self.base_font.glyph_by_name(name))
                .unwrap_or(GlyphId::NOTDEF);
        }

        let map = |subtable: &CmapSubtable<'_>, code: u32| {
            subtable.map(code).filter(|glyph| *glyph != GlyphId::NOTDEF)
        };
        let find = |platform: CmapPlatform, encoding: u16, code: u32| {
            subtables
                .iter()
                .filter(|s| s.platform() == platform && s.encoding_id() == encoding)
                .find_map(|s| map(s, code))
        };

        let glyph = if self.is_non_symbolic() {
            let Some(name) = self.code_to_name(code) else {
                return GlyphId::NOTDEF;
            };
            let unicode = match glyph_names::get(name) {
                Some(unicode) => unicode.chars().next(),
                None => unicode_from_name(name),
            };

            unicode
                .and_then(|c| find(CmapPlatform::Windows, 1, u32::from(c)))
                .or_else(|| {
                    let mac_code =
                        mac_os_roman::get_inverse(name).or_else(|| mac_roman::get_inverse(name))?;
                    find(CmapPlatform::Macintosh, 0, u32::from(mac_code))
                })
                .or_else(|| self.base_font.glyph_by_name(name))
                .or_else(|| glyph_num_string(name).map(GlyphId::new))
        } else {
            subtables
                .iter()
                .find_map(|s| match (s.platform(), s.encoding_id()) {
                    (CmapPlatform::Windows, 0 | 1) => [0x0000_u32, 0xF000, 0xF100, 0xF200]
                        .into_iter()
                        .find_map(|offset| map(s, u32::from(code) + offset)),
                    (CmapPlatform::Macintosh | CmapPlatform::Unicode, 0) => map(s, u32::from(code)),
                    _ => None,
                })
        };

        glyph.unwrap_or(GlyphId::NOTDEF)
    }

    fn glyph_width(&self, code: u8) -> f32 {
        self.widths.get(code).unwrap_or_else(|| {
            self.base_font
                .advance_width(self.map_code(code))
                .unwrap_or(0.0)
        })
    }
}

fn glyph_num_string(s: &str) -> Option<u32> {
    s.strip_prefix('g')?.parse().ok()
}
