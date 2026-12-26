use crate::FontData;
use crate::GlyphId;
use crate::util::hash128;
use crate::{HintingCache, UNITS_PER_EM};
use kurbo::{Affine, BezPath};
use skrifa::font::Kind;
use skrifa::raw::model::attribute::Style;
use skrifa::raw::model::charmap::Encoding;
use skrifa::raw::ps::cff::CffFontRef;
use skrifa::raw::tables::gsub::{SingleSubst, SubstitutionSubtables};
use skrifa::raw::{FontRef, TableProvider};
use skrifa::{
    DrawMemory, Font, GlyphSource, GlyphSourceOrder, HintOptions, OutlineSource, RasterTarget,
    ScalerFont, Tag,
};
use std::fmt::{Debug, Formatter};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

mod pen;

use pen::OutlinePath;

#[derive(Clone)]
pub(crate) struct FontProgram(Arc<Inner>);

impl FontProgram {
    pub(crate) fn new(data: FontData, index: u32, raw_hash: u128) -> Option<Self> {
        let (data, hash) = match repair_loca(&data, index) {
            Repair::Unneeded => (data, raw_hash),
            Repair::Repaired(repaired) => {
                let hash = hash128(&(repaired.as_ref().as_ref(), index));
                (repaired, hash)
            }
            Repair::Failed => return None,
        };
        let mut font = Font::new(data.clone(), index)?;

        // Some embedded OpenType fonts lack `maxp`, so skrifa finds no glyphs.
        if matches!(font.kind(), Kind::Sfnt(..))
            && font.num_glyphs() == 0
            && let Some(cff) = cff_table_font(&data, index)
        {
            font = cff;
        }

        // Reject invalid `post` versions, which skrifa accepts (pdf.js issue 9462).
        if matches!(font.kind(), Kind::Sfnt(..))
            && font.tables().post().is_ok_and(|p| {
                !matches!(
                    p.version().to_major_minor(),
                    (1, 0) | (2, 0) | (2, 5) | (3, 0)
                )
            })
        {
            return None;
        }

        let scaler = ScalerFont::unhinted(font.clone(), Some(UNITS_PER_EM));

        Some(Self(Arc::new(Inner {
            hash,
            data,
            font,
            scaler,
        })))
    }

    pub(crate) fn kind(&self) -> ProgramKind {
        match self.font().kind() {
            Kind::Sfnt(..) => ProgramKind::Sfnt,
            Kind::Cff(..) => ProgramKind::Cff,
            Kind::Type1(_) => ProgramKind::Type1,
        }
    }

    pub(crate) fn content_hash(&self) -> u128 {
        self.0.hash
    }

    pub(crate) fn data(&self) -> &FontData {
        &self.0.data
    }

    pub(crate) fn has_cff_outlines(&self) -> bool {
        self.cff().is_some()
    }

    pub(crate) fn is_cid_keyed(&self) -> bool {
        self.font().is_cid_keyed()
    }

    pub(crate) fn glyph_by_name(&self, name: &str) -> Option<GlyphId> {
        self.font().glyph_by_name(name).map(GlyphId::from_skrifa)
    }

    pub(crate) fn glyph_name(&self, glyph: GlyphId) -> Option<String> {
        let name = self.font().glyph_name(glyph.to_skrifa())?;
        if name.is_synthesized() {
            return None;
        }

        Some(name.as_str().to_string())
    }

    pub(crate) fn glyph_by_cid(&self, cid: u32) -> Option<GlyphId> {
        self.font().glyph_by_cid(cid).map(GlyphId::from_skrifa)
    }

    pub(crate) fn builtin_encoding_glyph(&self, code: u8) -> Option<GlyphId> {
        let font = self.font();
        let glyph = match font.kind() {
            Kind::Type1(t) => t.encoding()?.map(code),
            Kind::Cff(cff, _) => cff.encoding()?.map(code),
            Kind::Sfnt(..) => self.cff()?.encoding()?.map(code),
        };

        glyph.map(GlyphId::from_skrifa)
    }

    pub(crate) fn builtin_encoding_glyph_name(&self, code: u8) -> Option<&str> {
        let font = self.font();
        match font.kind() {
            Kind::Type1(t) => t.encoding()?.glyph_name(code),
            Kind::Cff(cff, _) => cff_glyph_name(&cff, cff.encoding()?.map(code)?),
            Kind::Sfnt(..) => {
                let cff = self.cff()?;
                cff_glyph_name(cff, cff.encoding()?.map(code)?)
            }
        }
    }

    pub(crate) fn cmap_glyph(&self, c: char) -> Option<GlyphId> {
        self.font()
            .charmap()
            .map_unicode(c)
            .map(GlyphId::from_skrifa)
    }

    pub(crate) fn vertical_glyph(&self, glyph: GlyphId) -> Option<GlyphId> {
        let gsub = self.font().tables().gsub().ok()?;
        let features = gsub.feature_list().ok()?;
        let lookups = gsub.lookup_list().ok()?.lookups();
        let glyph = glyph.to_skrifa();

        features
            .feature_records()
            .iter()
            .filter(|record| record.feature_tag() == Tag::new(b"vert"))
            .filter_map(|record| record.feature(features.offset_data()).ok())
            .flat_map(|feature| feature.lookup_list_indices())
            .filter_map(|index| lookups.get(usize::from(index.get())).ok()?.subtables().ok())
            .filter_map(|subtables| match subtables {
                SubstitutionSubtables::Single(subtables) => Some(subtables),
                _ => None,
            })
            .flat_map(|subtables| subtables.iter().flatten())
            .find_map(|subtable| single_substitute(&subtable, glyph))
            .map(|glyph| GlyphId::new(u32::from(glyph)))
    }

    pub(crate) fn cmap_variant_glyph(&self, c: char, selector: char) -> Option<GlyphId> {
        self.font()
            .charmap()
            .map_unicode_variant(c, selector)
            .map(GlyphId::from_skrifa)
    }

    pub(crate) fn cmap_subtables(&self) -> Vec<CmapSubtable<'_>> {
        let charmap = self.font().charmap();
        charmap
            .encodings()
            .filter_map(|encoding| {
                let (platform, encoding_id) = encoding.sfnt_ids()?;
                Some(CmapSubtable {
                    font: self.font(),
                    platform: match platform {
                        0 => CmapPlatform::Unicode,
                        1 => CmapPlatform::Macintosh,
                        3 => CmapPlatform::Windows,
                        _ => CmapPlatform::Other,
                    },
                    encoding_id,
                    encoding,
                })
            })
            .collect()
    }

    pub(crate) fn advance_width(&self, glyph: GlyphId) -> Option<f32> {
        let font = self.sfnt()?;
        let advance = font.glyph_metrics().h_advance(glyph.to_skrifa());

        Some(advance * UNITS_PER_EM / f32::from(font.units_per_em()))
    }

    pub(crate) fn weight(&self) -> Option<u32> {
        let weight = self.sfnt()?.default_attributes().weight.value().round() as u32;
        (weight > 0).then_some(weight)
    }

    pub(crate) fn is_italic(&self) -> bool {
        self.sfnt()
            .is_some_and(|font| font.default_attributes().style != Style::Normal)
    }

    pub(crate) fn is_monospace(&self) -> bool {
        self.sfnt()
            .and_then(|font| font.style_metrics().is_fixed_pitch)
            .unwrap_or(false)
    }

    pub(crate) fn hinted_outline(
        &self,
        glyph: GlyphId,
        ppem: f32,
        cache: &HintingCache,
    ) -> Option<BezPath> {
        // Fonts that need their instructions are drawn by `outline`, which runs them.
        if self.font().is_hint_reliant() {
            return None;
        }

        let scaler = cache.get_or_insert_with(self.content_hash(), ppem, || {
            // Like FreeType's light hinting, TrueType outlines use the auto-hinter.
            let options = match self.font().outline_glyphs().source() {
                Some(OutlineSource::Glyf) => HintOptions::auto(),
                _ => HintOptions::interpreter(),
            };
            let scaler = ScalerFont::hinted(
                self.font().clone(),
                ppem,
                options.with_target(RasterTarget::Light),
            );

            scaler.is_hinted().then_some(scaler)
        })?;

        let mut path = OutlinePath::new();
        scaler
            .outline(glyph.to_skrifa())?
            .draw(DrawMemory::Scratch, &mut path)
            .ok()?;

        Some(Affine::scale(f64::from(UNITS_PER_EM / ppem)) * path.take())
    }

    pub(crate) fn outline(&self, glyph: GlyphId) -> BezPath {
        let mut path = OutlinePath::new();
        if let Some(outline) = self.0.scaler.outline(glyph.to_skrifa()) {
            let _ = outline.draw(DrawMemory::Scratch, &mut path);
        }

        path.take()
    }

    fn font(&self) -> &Font {
        &self.0.font
    }

    fn cff(&self) -> Option<&CffFontRef<'_>> {
        self.font()
            .outline_glyphs_with(GlyphSourceOrder::new(&[GlyphSource::Cff]))
            .cff_font()
    }

    fn sfnt(&self) -> Option<&Font> {
        matches!(self.font().kind(), Kind::Sfnt(..)).then(|| self.font())
    }
}

impl Debug for FontProgram {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontProgram {{ .. }}")
    }
}

impl PartialEq for FontProgram {
    fn eq(&self, other: &Self) -> bool {
        self.content_hash() == other.content_hash()
    }
}

impl Eq for FontProgram {}

impl Hash for FontProgram {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u128(self.content_hash());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgramKind {
    Sfnt,
    Cff,
    Type1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CmapPlatform {
    Unicode,
    Macintosh,
    Windows,
    Other,
}

pub(crate) struct CmapSubtable<'a> {
    font: &'a Font,
    platform: CmapPlatform,
    encoding_id: u16,
    encoding: Encoding,
}

impl CmapSubtable<'_> {
    pub(crate) fn platform(&self) -> CmapPlatform {
        self.platform
    }

    pub(crate) fn encoding_id(&self) -> u16 {
        self.encoding_id
    }

    pub(crate) fn map(&self, code: u32) -> Option<GlyphId> {
        self.font
            .charmap()
            .map_code(self.encoding, code)
            .map(GlyphId::from_skrifa)
    }
}

struct Inner {
    hash: u128,
    data: FontData,
    font: Font,
    scaler: ScalerFont,
}

fn cff_table_font(data: &FontData, index: u32) -> Option<Font> {
    let bytes = data.as_ref().as_ref();
    let record = *FontRef::from_index(bytes, index)
        .ok()?
        .table_directory()
        .table_records()
        .iter()
        .find(|record| record.tag() == Tag::new(b"CFF "))?;
    let start = record.offset() as usize;
    let range = start..start.checked_add(record.length() as usize)?;
    bytes.get(range.clone())?;

    let table: FontData = Arc::new(TableData {
        font: data.clone(),
        range,
    });
    Font::new(table, 0)
}

enum Repair {
    Unneeded,
    Repaired(FontData),
    Failed,
}

fn repair_loca(data: &FontData, index: u32) -> Repair {
    let Ok(font) = FontRef::from_index(data.as_ref().as_ref(), index) else {
        return Repair::Unneeded;
    };
    if font.ttc_index().is_some() {
        return Repair::Unneeded;
    }
    let (Ok(head), Ok(maxp), Some(table)) =
        (font.head(), font.maxp(), font.table_data(Tag::new(b"loca")))
    else {
        return Repair::Unneeded;
    };
    let format = head.index_to_loc_format();
    let num_glyphs = usize::from(maxp.num_glyphs());
    let is_long = match format {
        0 => false,
        1 => true,
        _ => table.len() >= (num_glyphs + 1) * 4,
    };
    let Ok(loca) = font.loca(is_long) else {
        return Repair::Failed;
    };
    if matches!(format, 0 | 1) && loca.all_offsets_are_ascending() {
        return Repair::Unneeded;
    }

    repaired_loca(&font, loca, num_glyphs).map_or(Repair::Failed, Repair::Repaired)
}

fn repaired_loca(
    font: &FontRef<'_>,
    loca: skrifa::raw::tables::loca::Loca<'_>,
    num_glyphs: usize,
) -> Option<FontData> {
    let source = font.data().as_bytes();
    let records = font.table_directory().table_records();
    let mut ranges = Vec::new();
    let mut replaced = 0;
    for record in records {
        if matches!(&record.tag().to_be_bytes(), b"head" | b"loca" | b"glyf") {
            replaced += 1;
            continue;
        }
        let start = record.offset() as usize;
        let end = start.checked_add(record.length() as usize)?;
        if start == 0 || end > source.len() {
            return None;
        }
        if start != end {
            ranges.push((start, end));
        }
    }
    ranges.sort_unstable();
    if replaced != 3 || ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return None;
    }

    let glyf = font.table_data(Tag::new(b"glyf"))?.as_bytes();
    let offsets = (0..=num_glyphs)
        .map(|i| Some(loca.get_raw(i)? as usize))
        .collect::<Option<Vec<_>>>()?;
    let mut ends = offsets.clone();
    ends.push(glyf.len());
    ends.sort_unstable();
    ends.dedup();

    let mut new_glyf = Vec::with_capacity(glyf.len());
    let mut new_loca = Vec::with_capacity((num_glyphs + 1) * 4);
    for pair in offsets.windows(2) {
        new_loca.extend_from_slice(&u32::try_from(new_glyf.len()).ok()?.to_be_bytes());
        let start = pair[0];
        let end = ends[ends.partition_point(|&o| o <= start)..]
            .first()
            .map_or(start, |&end| end.min(glyf.len()));
        // Glyphs may share data, so the copies need a bound.
        if pair[1] != start
            && let Some(data) = glyf.get(start..end)
            && new_glyf.len() + data.len() <= 2 * glyf.len()
        {
            new_glyf.extend_from_slice(data);
        }
    }
    new_loca.extend_from_slice(&u32::try_from(new_glyf.len()).ok()?.to_be_bytes());

    let mut new_head = font.table_data(Tag::new(b"head"))?.as_bytes().to_vec();
    new_head
        .get_mut(50..52)?
        .copy_from_slice(&1_u16.to_be_bytes());

    let tables: Vec<_> = records
        .iter()
        .map(|record| {
            let tag = record.tag();
            let start = record.offset() as usize;
            let table = match &tag.to_be_bytes() {
                b"head" => new_head.as_slice(),
                b"loca" => &new_loca,
                b"glyf" => &new_glyf,
                _ => &source[start..start + record.length() as usize],
            };
            (tag, table)
        })
        .collect();
    let mut offset = 12 + 16 * u32::from(font.table_directory().num_tables());
    let total_len = tables.iter().try_fold(offset, |size, (_, table)| {
        size.checked_add(
            u32::try_from(table.len())
                .ok()?
                .checked_next_multiple_of(4)?,
        )
    })?;
    let mut out = Vec::new();
    out.try_reserve_exact(usize::try_from(total_len).ok()?)
        .ok()?;
    out.extend_from_slice(&source[..12]);
    for (tag, table) in &tables {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&0_u32.to_be_bytes());
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&(table.len() as u32).to_be_bytes());
        offset += (table.len() as u32).next_multiple_of(4);
    }
    for (_, table) in tables {
        out.extend_from_slice(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }

    Some(Arc::new(out.into_boxed_slice()))
}

struct TableData {
    font: FontData,
    range: Range<usize>,
}

impl AsRef<[u8]> for TableData {
    fn as_ref(&self) -> &[u8] {
        &self.font.as_ref().as_ref()[self.range.clone()]
    }
}

fn single_substitute(subtable: &SingleSubst<'_>, glyph: skrifa::GlyphId) -> Option<u16> {
    match subtable {
        SingleSubst::Format1(table) => {
            table.coverage().ok()?.get(glyph)?;
            Some((glyph.to_u32() as i32 + i32::from(table.delta_glyph_id())) as u16)
        }
        SingleSubst::Format2(table) => {
            let index = table.coverage().ok()?.get(glyph)?;
            let substitute = table.substitute_glyph_ids().get(index as usize)?;
            Some(substitute.get().to_u16())
        }
        SingleSubst::Format3(_) | SingleSubst::Format4(_) => None,
    }
}

fn cff_glyph_name<'a>(cff: &CffFontRef<'a>, glyph: skrifa::GlyphId) -> Option<&'a str> {
    if cff.is_cid() {
        return None;
    }

    let sid = cff.charset()?.string_id(glyph)?;
    std::str::from_utf8(cff.string(sid)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broken_loca(aliases: u16, len: u32) -> Vec<u8> {
        let mut broken = b"\0\x01\0\0".to_vec();
        let mut head = [0; 54];
        head[51] = 2;
        let tables = [
            (b"glyf", &[0; 4][..]),
            (b"head", &head),
            (b"loca", &[0, 0, 0, 2]),
            (b"maxp", &[0, 0, 0x50, 0, 0, 1]),
        ];
        let count = tables.len() as u16 + aliases;
        broken.extend(count.to_be_bytes());
        broken.extend([0; 6]);
        let mut offset = 12 + 16 * u32::from(count);
        for (tag, bytes) in tables {
            broken.extend(tag);
            broken.extend([0; 4]);
            broken.extend(offset.to_be_bytes());
            broken.extend((bytes.len() as u32).to_be_bytes());
            offset += bytes.len() as u32;
        }
        for i in 0..aliases {
            broken.extend(b"zz");
            broken.extend(i.to_be_bytes());
            broken.extend([0; 4]);
            broken.extend(offset.to_be_bytes());
            broken.extend(len.to_be_bytes());
        }
        for (_, bytes) in tables {
            broken.extend(bytes);
        }

        broken.resize((offset + len) as usize, 0);
        broken
    }

    #[test]
    fn overlapping_unmodified_tables() {
        for (aliases, len) in [(2, 16), (4096, 1 << 20)] {
            let data = broken_loca(aliases, len);
            assert!(FontProgram::new(Arc::new(data), 0, 0).is_none());
        }
    }

    #[test]
    fn embedded_programs_share_decoded_data() {
        use crate::{FontCache, FontQuery, FontResolverFn, StandardFont, hash128};
        use hayro_syntax::object::{FromBytes, Stream};
        use std::sync::Arc;

        let broken = broken_loca(0, 0);
        for data in [
            include_bytes!("../../assets/FoxitSans.pfb").as_slice(),
            &broken,
        ] {
            let cache = FontCache::new();
            let resolved = Arc::new(data.to_vec());
            let resolver: FontResolverFn = Arc::new(move |_| Some((resolved.clone(), 0)));
            let loader = cache.program_loader(&resolver);
            let load = |id| {
                let header = format!("<< /ID {id} /Length {} >> stream\n", data.len());
                let raw = [header.as_bytes(), data, b"\nendstream"].concat();
                loader.load(&Stream::from_bytes(&raw).unwrap()).unwrap()
            };
            let first = load(1);
            let second = load(2);
            let resolved = loader
                .resolve(&FontQuery::Standard(StandardFont::Helvetica))
                .unwrap();
            assert!(std::ptr::eq(first.data(), second.data()));
            assert!(std::ptr::eq(first.data(), resolved.data()));
            let bytes = first.data().as_ref().as_ref();
            if data == broken {
                assert_ne!(bytes, data);
            }
            assert_eq!(first.content_hash(), hash128(&(bytes, 0_u32)));
        }
    }
}
