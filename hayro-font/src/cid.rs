use crate::CMapResolverFn;
use crate::CharCode;
use crate::FontLoader;
use crate::GlyphId;
use crate::generated::microsoft_glyph_order;
use crate::program::{FontProgram, ProgramKind};
use crate::query::FontFlags;
use crate::standard_font::{StandardMatch, select_standard_font};
use crate::{FallbackFontQuery, FontQuery, read_to_unicode, stretch_factor, strip_subset_prefix};
use hayro_cmap::{BfString, CMap, CharacterCollection, Cid, CidFamily, WritingMode};
use hayro_syntax::object;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::dict::names::*;
use hayro_syntax::object::{Array, Object};
use kurbo::Vec2;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::ops::Deref;

#[derive(Debug)]
pub(crate) struct Type0Font {
    program: FontProgram,
    horizontal: bool,
    dw: f32,
    dw2: (f32, f32),
    widths: Widths<f32>,
    encoding: CMap,
    to_unicode: UnicodeMap,
    widths2: Widths<[f32; 3]>,
    cid_to_gid_map: CidToGidMap,
    postscript_name: Option<String>,
    font_flags: FontFlags,
    fallback: bool,
}

impl Type0Font {
    pub(crate) fn new(dict: &Dict<'_>, loader: &FontLoader<'_>) -> Option<Self> {
        let cmap_resolver = loader.cmap_resolver;
        let cmap = read_encoding(&dict.get::<Object<'_>>(ENCODING)?, cmap_resolver, 0)?;

        let horizontal = cmap.metadata().writing_mode != Some(WritingMode::Vertical);

        let descendant_font = dict
            .get::<Array<'_>>(DESCENDANT_FONTS)?
            .iter::<Dict<'_>>()
            .next()?;
        let font_descriptor = descendant_font
            .get::<Dict<'_>>(FONT_DESC)
            .unwrap_or_default();

        let character_collection = cmap
            .metadata()
            .character_collection
            .clone()
            .filter(|cc| cc.family != CidFamily::AdobeIdentity)
            .or_else(|| read_cid_system_info(&descendant_font));

        let widths = descendant_font
            .get::<Array<'_>>(W)
            .and_then(|a| read_widths(&a))
            .unwrap_or_default();

        let (program, fallback) = match load_program(&font_descriptor, loader) {
            Some(program) => (program, false),
            None => {
                let is_cjk = character_collection.as_ref().is_some_and(|cc| {
                    matches!(
                        cc.family,
                        CidFamily::AdobeJapan1
                            | CidFamily::AdobeGB1
                            | CidFamily::AdobeCNS1
                            | CidFamily::AdobeKorea1
                    )
                });
                // CJK font names often contain generic words like "Sans" or "Serif".
                let standard = select_standard_font(dict, &font_descriptor)
                    .filter(|(_, kind)| !is_cjk || *kind != StandardMatch::Generic);

                let query = if let Some((standard, _)) = standard {
                    FontQuery::Standard(standard)
                } else {
                    FontQuery::Fallback(FallbackFontQuery::new(
                        dict,
                        &font_descriptor,
                        widths.values(),
                        character_collection.clone(),
                    ))
                };

                (loader.programs.resolve(&query)?, true)
            }
        };

        let default_width = descendant_font.get::<f32>(DW).unwrap_or(1000.0);
        let dw2 = descendant_font
            .get::<[f32; 2]>(DW2)
            .map(|v| (v[0], v[1]))
            .unwrap_or((880.0, -1000.0));

        let widths2 = descendant_font
            .get::<Array<'_>>(W2)
            .and_then(|a| read_widths2(&a))
            .unwrap_or_default();
        let needs_inverse = program.kind() == ProgramKind::Cff && program.is_cid_keyed();
        let cid_to_gid_map = CidToGidMap::new(&descendant_font, needs_inverse).unwrap_or_default();
        let postscript_name = dict
            .get::<Name<'_>>(BASE_FONT)
            .map(|n| strip_subset_prefix(n.as_str()).to_string());

        let mut to_unicode = UnicodeMap::new(dict, character_collection.as_ref(), cmap_resolver);
        if fallback
            && matches!(to_unicode, UnicodeMap::None)
            && descendant_font.get::<Name<'_>>(SUBTYPE).as_deref() == Some(CID_FONT_TYPE2)
            && postscript_name
                .as_deref()
                .is_some_and(has_microsoft_glyph_order)
        {
            to_unicode = UnicodeMap::MicrosoftGlyphOrder;
        }

        let font_flags = FontFlags::from_descriptor(&font_descriptor);

        Some(Self {
            horizontal,
            encoding: cmap,
            to_unicode,
            program,
            dw: default_width,
            dw2,
            widths,
            widths2,
            cid_to_gid_map,
            postscript_name,
            font_flags,
            fallback,
        })
    }

    pub(crate) fn map_code(&self, code: CharCode) -> GlyphId {
        let Some(cid) = self.code_to_cid(code) else {
            return GlyphId::NOTDEF;
        };

        if self.fallback
            && let Some(glyph) = self.map_via_unicode(code, cid)
        {
            if self.wants_vertical_form(code, cid)
                && let Some(vertical) = self.program.vertical_glyph(glyph)
            {
                return vertical;
            }

            return glyph;
        }

        match self.program.kind() {
            ProgramKind::Sfnt => self.cid_to_gid_map.map(cid as u16),
            ProgramKind::Cff => {
                if self.program.is_cid_keyed() {
                    // Acrobat applies `CIDToGIDMap`s to CFF fonts inversely (pdf.js PR 15563).
                    if matches!(self.cid_to_gid_map, CidToGidMap::Identity) {
                        self.program.glyph_by_cid(cid).unwrap_or(GlyphId::NOTDEF)
                    } else {
                        GlyphId::new(self.cid_to_gid_map.inverse_map(GlyphId::new(cid)) as u32)
                    }
                } else {
                    self.cid_to_gid_map.map(cid as u16)
                }
            }
            ProgramKind::Type1 => GlyphId::new(cid),
        }
    }

    pub(crate) fn program(&self) -> FontProgram {
        self.program.clone()
    }

    pub(crate) fn glyph_stretch(&self, glyph: GlyphId, code: CharCode) -> f64 {
        if self.fallback
            && let Some(cid) = self.code_to_cid(code)
            && let Some(actual_width) = self.program.advance_width(glyph)
            // Stretching to `DW` gives bad results, so only explicit `W` entries count.
            && let Some(expected_width) = self.widths.get(cid)
        {
            return stretch_factor(expected_width, actual_width);
        }

        1.0
    }

    pub(crate) fn font_data(&self) -> Option<crate::FontData> {
        match self.program.kind() {
            ProgramKind::Sfnt | ProgramKind::Cff => Some(self.program.data().clone()),
            ProgramKind::Type1 => None,
        }
    }

    pub(crate) fn postscript_name(&self) -> Option<&str> {
        self.postscript_name.as_deref()
    }

    pub(crate) fn weight(&self) -> Option<u32> {
        self.program.weight()
    }

    pub(crate) fn is_italic(&self) -> bool {
        self.font_flags.contains(FontFlags::ITALIC) || self.program.is_italic()
    }

    pub(crate) fn is_serif(&self) -> bool {
        self.font_flags.contains(FontFlags::SERIF)
    }

    pub(crate) fn is_monospace(&self) -> bool {
        self.font_flags.contains(FontFlags::FIXED_PITCH) || self.program.is_monospace()
    }

    pub(crate) fn code_advance(&self, code: CharCode) -> Vec2 {
        let cid = self.code_to_cid(code).unwrap_or(0);
        if self.horizontal {
            Vec2::new(self.horizontal_width(cid) as f64, 0.0)
        } else if let Some([w, _, _]) = self.widths2.get(cid) {
            Vec2::new(0.0, w as f64)
        } else {
            Vec2::new(0.0, self.dw2.1 as f64)
        }
    }

    pub(crate) fn is_horizontal(&self) -> bool {
        self.horizontal
    }

    pub(crate) fn read_code(&self, bytes: &[u8]) -> Option<CharCode> {
        let mut value = 0_u32;

        for (len, byte) in (1..=4).zip(bytes) {
            value = (value << 8) | *byte as u32;

            if self.encoding.lookup_cid_code(value, len).is_some() {
                return Some(CharCode { value, len });
            }
        }

        bytes.first().copied().map(CharCode::single_byte)
    }

    pub(crate) fn origin_displacement(&self, code: CharCode) -> Vec2 {
        let cid = self.code_to_cid(code).unwrap_or(0);

        if self.is_horizontal() {
            Vec2::default()
        } else if let Some([_, v1, v2]) = self.widths2.get(cid) {
            Vec2::new(-v1 as f64, -v2 as f64)
        } else {
            Vec2::new(-self.horizontal_width(cid) as f64 / 2.0, -self.dw2.0 as f64)
        }
    }

    pub(crate) fn char_code_to_unicode(&self, code: CharCode) -> Option<BfString> {
        match &self.to_unicode {
            UnicodeMap::None => None,
            UnicodeMap::ByCode(cmap) => lookup_unicode(cmap, code.value),
            UnicodeMap::ByCid(cmap) => cmap.lookup_bf_string(self.code_to_cid(code).unwrap_or(0)),
            UnicodeMap::MicrosoftGlyphOrder => self.microsoft_char(self.code_to_cid(code)?),
        }
    }

    fn microsoft_char(&self, cid: Cid) -> Option<BfString> {
        let glyph = self.cid_to_gid_map.map(cid as u16);

        microsoft_glyph_order::get(glyph.to_u32()).map(BfString::Char)
    }

    fn wants_vertical_form(&self, code: CharCode, cid: u32) -> bool {
        if self.horizontal {
            return false;
        }

        std::iter::successors(self.encoding.base(), |cmap| cmap.base())
            .find(|cmap| cmap.metadata().writing_mode != Some(WritingMode::Vertical))
            .is_some_and(|horizontal| horizontal.lookup_cid_code(code.value, code.len) != Some(cid))
    }

    fn code_to_cid(&self, code: CharCode) -> Option<u32> {
        self.encoding.lookup_cid_code(code.value, code.len)
    }

    fn map_via_unicode(&self, code: CharCode, cid: Cid) -> Option<GlyphId> {
        let unicode = match &self.to_unicode {
            UnicodeMap::None => return None,
            UnicodeMap::ByCode(cmap) => lookup_unicode(cmap, code.value)?,
            UnicodeMap::ByCid(cmap) => lookup_unicode(cmap, cid)?,
            // The glyphs of the substitute are ordered differently, so don't use them as they are.
            UnicodeMap::MicrosoftGlyphOrder => match self.microsoft_char(cid) {
                Some(unicode) => unicode,
                None => return Some(GlyphId::NOTDEF),
            },
        };

        let string = match unicode {
            BfString::Char(c) => {
                return Some(self.program.cmap_glyph(c).unwrap_or(GlyphId::NOTDEF));
            }
            BfString::String(s) => s,
        };

        if !matches!(self.to_unicode, UnicodeMap::ByCid(_))
            || self.program.kind() != ProgramKind::Sfnt
        {
            return None;
        }

        let mut chars = string.chars();
        let glyph = match (chars.next(), chars.next(), chars.next()) {
            (Some(c), Some(selector), None) if is_variation_selector(selector) => self
                .program
                .cmap_variant_glyph(c, selector)
                .or_else(|| self.program.cmap_glyph(c)),
            _ => None,
        };

        Some(glyph.unwrap_or(GlyphId::NOTDEF))
    }

    fn horizontal_width(&self, cid: u32) -> f32 {
        self.widths.get(cid).unwrap_or(self.dw)
    }
}

#[derive(Debug)]
enum UnicodeMap {
    None,
    ByCode(CMap),
    ByCid(CMap),
    // Some producers store the glyphs of these fonts as CIDs without embedding the font.
    MicrosoftGlyphOrder,
}

impl UnicodeMap {
    fn new(
        dict: &Dict<'_>,
        character_collection: Option<&CharacterCollection>,
        cmap_resolver: &CMapResolverFn,
    ) -> Self {
        if let Some(cmap) = read_to_unicode(dict, cmap_resolver) {
            return Self::ByCode(cmap);
        }

        character_collection
            .and_then(|cc| cc.family.ucs2_cmap())
            .and_then(|name| (cmap_resolver)(name))
            .and_then(|data| CMap::parse(data, &**cmap_resolver))
            .map_or(Self::None, Self::ByCid)
    }
}

#[derive(Debug, Default)]
enum CidToGidMap {
    #[default]
    Identity,
    Mapped {
        forward: Vec<u16>,
        inverse: FxHashMap<GlyphId, u16>,
    },
}

impl CidToGidMap {
    fn new(dict: &Dict<'_>, with_inverse: bool) -> Option<Self> {
        if let Some(name) = dict.get::<Name<'_>>(CID_TO_GID_MAP) {
            if name.deref() == IDENTITY {
                Some(Self::Identity)
            } else {
                None
            }
        } else if let Some(stream) = dict.get::<Stream<'_>>(CID_TO_GID_MAP) {
            let decoded = stream.decoded_data().ok()?;
            let forward: Vec<u16> = decoded
                .as_chunks::<2>()
                .0
                .iter()
                .take(usize::from(u16::MAX) + 1)
                .map(|gid| u16::from_be_bytes(*gid))
                .collect();

            let mut inverse = FxHashMap::default();
            if with_inverse {
                inverse.reserve(forward.len());
                for (cid, gid) in forward.iter().enumerate() {
                    inverse.insert(GlyphId::new(u32::from(*gid)), cid as u16);
                }
            }

            Some(Self::Mapped { forward, inverse })
        } else {
            None
        }
    }

    fn map(&self, code: u16) -> GlyphId {
        match self {
            Self::Identity => GlyphId::new(code as u32),
            Self::Mapped { forward, .. } => forward
                .get(usize::from(code))
                .map_or(GlyphId::NOTDEF, |gid| GlyphId::new(u32::from(*gid))),
        }
    }

    fn inverse_map(&self, gid: GlyphId) -> u16 {
        match self {
            Self::Identity => gid.to_u32() as u16,
            Self::Mapped { inverse, .. } => {
                inverse.get(&gid).copied().unwrap_or(gid.to_u32() as u16)
            }
        }
    }
}

fn has_microsoft_glyph_order(postscript_name: &str) -> bool {
    ["Arial", "TimesNewRoman", "CourierNew"]
        .iter()
        .any(|family| {
            postscript_name
                .strip_prefix(family)
                // Excludes fonts with another order, such as Arial Unicode and Arial Black.
                .is_some_and(|style| {
                    (style.is_empty() || style.starts_with(['-', ',', 'M', 'P']))
                        && !style.contains("Black")
                })
        })
}

fn load_program(descriptor: &Dict<'_>, loader: &FontLoader<'_>) -> Option<FontProgram> {
    // Ignore the CIDFont subtype, as some PDFs pair it with the wrong font file.
    let stream = descriptor
        .get::<Stream<'_>>(FONT_FILE2)
        .or_else(|| descriptor.get::<Stream<'_>>(FONT_FILE3))
        // `FontFile` is not allowed for CIDFonts, but Acrobat accepts it (PDFBOX-2599).
        .or_else(|| descriptor.get::<Stream<'_>>(FONT_FILE))?;

    loader.programs.load(&stream)
}

#[derive(Debug, Default)]
struct Widths<T> {
    ranges: BTreeMap<u32, (u32, T)>,
}

impl<T: Copy> Widths<T> {
    fn new(entries: Vec<(u32, u32, T)>) -> Self {
        let mut ranges = BTreeMap::new();

        for (first, last, value) in entries {
            if let Some((&start, &(end, old))) = ranges.range(..first).next_back()
                && end >= first
            {
                ranges.insert(start, (first - 1, old));

                if end > last {
                    ranges.insert(last + 1, (end, old));
                }
            }

            while let Some((&start, &(end, old))) = ranges.range(first..=last).next() {
                ranges.remove(&start);

                if end > last {
                    ranges.insert(last + 1, (end, old));
                }
            }

            ranges.insert(first, (last, value));
        }

        Self { ranges }
    }

    fn values(&self) -> impl Iterator<Item = T> + '_ {
        self.ranges.values().map(|(_, value)| *value)
    }

    fn get(&self, cid: u32) -> Option<T> {
        let (_, &(last, value)) = self.ranges.range(..=cid).next_back()?;

        (cid <= last).then_some(value)
    }
}

fn read_widths(arr: &Array<'_>) -> Option<Widths<f32>> {
    let mut ranges = vec![];
    let mut iter = arr.raw_iter();

    while let Some(mut first) = iter.next_as::<u32>() {
        match iter.next_as::<Object<'_>>() {
            Some(Object::Array(widths)) => {
                for width in widths.iter::<f32>() {
                    ranges.push((first, first, width));
                    first = first.checked_add(1)?;
                }
            }
            Some(last) => {
                let (Some(last), Some(width)) = (last.cast::<u32>(), iter.next_as::<f32>()) else {
                    break;
                };

                if first <= last {
                    ranges.push((first, last, width));
                }
            }
            None => break,
        }
    }

    Some(Widths::new(ranges))
}

fn read_widths2(arr: &Array<'_>) -> Option<Widths<[f32; 3]>> {
    let mut ranges = vec![];
    let mut iter = arr.raw_iter();

    while let Some(mut first) = iter.next_as::<u32>() {
        match iter.next_as::<Object<'_>>() {
            Some(Object::Array(widths)) => {
                let mut widths = widths.iter::<f32>();

                while let Some(w) = widths.next() {
                    let v1 = widths.next()?;
                    let v2 = widths.next()?;
                    ranges.push((first, first, [w, v1, v2]));
                    first = first.checked_add(1)?;
                }
            }
            Some(last) => {
                let (Some(last), Some(w), Some(v1), Some(v2)) = (
                    last.cast::<u32>(),
                    iter.next_as::<f32>(),
                    iter.next_as::<f32>(),
                    iter.next_as::<f32>(),
                ) else {
                    break;
                };

                if first <= last {
                    ranges.push((first, last, [w, v1, v2]));
                }
            }
            None => break,
        }
    }

    Some(Widths::new(ranges))
}

fn read_cid_system_info(descendant_font: &Dict<'_>) -> Option<CharacterCollection> {
    let info = descendant_font.get::<Dict<'_>>(CIDSYSTEMINFO)?;
    let registry = info.get::<object::String<'_>>(REGISTRY)?;
    let ordering = info.get::<object::String<'_>>(ORDERING)?;
    let supplement = info.get::<i32>(SUPPLEMENT).unwrap_or(0);
    let family = CidFamily::from_registry_ordering(registry.deref(), ordering.deref());

    Some(CharacterCollection { family, supplement })
}

fn read_encoding(object: &Object<'_>, cmap_resolver: &CMapResolverFn, depth: u32) -> Option<CMap> {
    const MAX_DEPTH: u32 = 16;
    if depth >= MAX_DEPTH {
        return None;
    }

    match object {
        Object::Name(n) => {
            let cmap_type = hayro_cmap::CMapName::from_bytes(n.deref());
            match cmap_type {
                hayro_cmap::CMapName::IdentityH => Some(CMap::identity_h()),
                hayro_cmap::CMapName::IdentityV => Some(CMap::identity_v()),
                _ => CMap::parse((cmap_resolver)(cmap_type)?, &**cmap_resolver),
            }
        }
        Object::Stream(s) => {
            if let Some(base @ (Object::Name(_) | Object::Stream(_))) =
                s.dict().get::<Object<'_>>(USE_CMAP)
            {
                let base = read_encoding(&base, cmap_resolver, depth + 1)?;
                return CMap::parse_with_base(&s.decoded_data().ok()?, base);
            }

            CMap::parse(&s.decoded_data().ok()?, &**cmap_resolver)
        }
        _ => None,
    }
}

fn lookup_unicode(cmap: &CMap, code: u32) -> Option<BfString> {
    cmap.lookup_bf_string(code).or_else(|| {
        // Some `ToUnicode` maps use `cidrange` instead of `bfrange` (pdfjs_issue9367).
        (1..=4)
            .find_map(|len| char::from_u32(cmap.lookup_cid_code(code, len)?))
            .map(BfString::Char)
    })
}

fn is_variation_selector(c: char) -> bool {
    matches!(u32::from(c), 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

#[cfg(test)]
mod tests {
    use super::read_widths;
    use crate::standard_font::StandardFont;
    use crate::{
        CMapResolverFn, CharCode, FontCache, FontGlyph, FontQuery, FontResolverFn, GlyphId,
    };
    use hayro_cmap::BfString;
    use hayro_syntax::object::{Array, Dict, FromBytes};
    use std::sync::{Arc, Mutex};

    fn query_for(base_font: &str, ordering: &str) -> String {
        let data = format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{base_font} /Encoding /Identity-H \
             /DescendantFonts [ << /Type /Font /Subtype /CIDFontType0 \
             /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement 0 >> >> ] >>"
        );
        let dict = Dict::from_bytes(data.as_bytes()).unwrap();
        let queries = Arc::new(Mutex::new(vec![]));
        let recorded = queries.clone();
        let font_resolver: FontResolverFn = Arc::new(move |query| {
            recorded.lock().unwrap().push(match query {
                FontQuery::Standard(s) => format!("{s:?}"),
                FontQuery::Fallback(f) => format!("{:?}", f.character_collection.as_ref()?.family),
            });
            Some(StandardFont::Helvetica.font_data())
        });
        let cmap_resolver: CMapResolverFn = Arc::new(|_| None);

        let _ = FontCache::new().font(&dict, &font_resolver, &cmap_resolver);
        queries.lock().unwrap().join(", ")
    }

    #[test]
    fn non_embedded_cjk_fonts() {
        assert_eq!(query_for("NotoSansKR-Regular", "Korea1"), "AdobeKorea1");
        assert_eq!(query_for("SourceHanSerifSC", "GB1"), "AdobeGB1");
        assert_eq!(query_for("TimesNewRomanPSMT", "GB1"), "TimesRoman");
        assert_eq!(query_for("ArialMT", "Japan1"), "Helvetica");
        assert_eq!(query_for("NotoSans-Regular", "Identity"), "Helvetica");
    }

    #[test]
    fn microsoft_glyph_order() {
        let map = |base_font: &str| {
            let data = format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont /{base_font} /Encoding /Identity-H \
                 /DescendantFonts [ << /Type /Font /Subtype /CIDFontType2 \
                 /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) >> >> ] >>"
            );
            let dict = Dict::from_bytes(data.as_bytes()).unwrap();
            let font_resolver: FontResolverFn =
                Arc::new(|_| Some(StandardFont::Helvetica.font_data()));
            let cmap_resolver: CMapResolverFn = Arc::new(|_| None);
            let font = FontCache::new()
                .font(&dict, &font_resolver, &cmap_resolver)
                .unwrap();

            [36, 179, 208, 602].map(|value| {
                let code = CharCode { value, len: 2 };
                match font.glyph(font.map_code(code), code) {
                    FontGlyph::Outline(glyph) => glyph.as_unicode(),
                    FontGlyph::Type3(_) => None,
                }
            })
        };
        let expected = ['A', '“', 'Ô', 'а'].map(|c| Some(BfString::Char(c)));

        assert_eq!(map("ArialMT"), expected);
        assert_eq!(map("ABCDEF+TimesNewRomanPS-BoldMT"), expected);
        assert_eq!(map("CourierNew,Bold"), expected);
        assert_eq!(map("ArialNarrow"), [None, None, None, None]);
        assert_eq!(map("Arial-Black"), [None, None, None, None]);
        assert_eq!(map("Arial,BlackItalic"), [None, None, None, None]);
    }

    #[test]
    fn width_ranges() {
        let array = Array::from_bytes(b"[0 4294967295 500 10 [600 700] 20 30 800 25 40 900]");
        let widths = read_widths(&array.unwrap()).unwrap();
        let cids = [0, 9, 10, 11, 12, 20, 24, 25, 40, 41, u32::MAX];

        assert_eq!(
            cids.map(|cid| widths.get(cid).unwrap()),
            [
                500.0, 500.0, 600.0, 700.0, 500.0, 800.0, 800.0, 900.0, 900.0, 500.0, 500.0
            ]
        );
    }

    #[test]
    fn non_embedded_glyphs() {
        let data = b"<< /Type /Font /Subtype /Type0 /BaseFont /ArialMT /Encoding /Identity-H \
            /DescendantFonts [ << /Type /Font /Subtype /CIDFontType2 \
            /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 0 >> >> ] >>";
        let dict = Dict::from_bytes(data).unwrap();
        let font_resolver: FontResolverFn = Arc::new(|_| Some(StandardFont::Helvetica.font_data()));
        let cmap_resolver: CMapResolverFn = Arc::new(|_| {
            Some(
                b"1 begincodespacerange <0000> <FFFF> endcodespacerange \
                7 beginbfchar <0001> <0020> <0002> <00A0> <0003> <002D> <0004> <00AD> \
                <0005> <2219> <0006> <00B7> <0007> <3042> endbfchar",
            )
        });
        let font = FontCache::new()
            .font(&dict, &font_resolver, &cmap_resolver)
            .unwrap();
        let glyph = |value| font.map_code(CharCode { value, len: 2 });

        assert_eq!(glyph(2), glyph(1));
        assert_eq!(glyph(4), glyph(3));
        assert_eq!(glyph(6), glyph(5));
        assert_eq!(glyph(7), GlyphId::NOTDEF);
    }
}
