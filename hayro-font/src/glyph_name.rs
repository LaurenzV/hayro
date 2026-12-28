use crate::generated::{additional_glyph_names, tex_glyph_names};
use hayro_cmap::BfString;
use skrifa::raw::ps::agl;

pub(crate) fn glyph_name_to_unicode(name: &str, is_zapf_dingbats: bool) -> Option<BfString> {
    let mut out = String::new();

    for component in glyph_name_base(name).split('_') {
        if !is_zapf_dingbats && is_dingbat_name(component) {
            continue;
        }

        let mut chars = agl::name_to_chars(component).peekable();

        if chars.peek().is_some() {
            out.extend(chars);
        } else if let Some(c) = additional_glyph_names::get(component) {
            out.push(c);
        } else if let Some(unicode_str) = tex_glyph_names::get(component) {
            out.push_str(unicode_str);
        }
    }

    BfString::from_string(out)
}

pub(crate) fn glyph_name_to_char(name: &str) -> Option<char> {
    // `agl` maps variants such as `A.alt` to the character of their base glyph.
    if name.contains('.') || is_dingbat_name(name) {
        return None;
    }

    agl::name_to_char(name).or_else(|| additional_glyph_names::get(name))
}

pub(crate) fn unicode_from_name(name: &str) -> Option<char> {
    let hex = name
        .strip_prefix("uni")
        .or_else(|| name.strip_prefix('u'))?;

    char::from_u32(u32::from_str_radix(hex, 16).ok()?)
}

pub(crate) fn normalized_glyph_name(name: &str) -> &str {
    match name {
        "nbspace" => "space",
        "sfthyphen" => "hyphen",
        _ => name,
    }
}

pub(crate) fn glyph_name_base(name: &str) -> &str {
    name.split_once('.').map_or(name, |(base, _)| base)
}

// `agl` includes the names of ITC Zapf Dingbats, which other fonts can use for unrelated glyphs.
fn is_dingbat_name(name: &str) -> bool {
    name.strip_prefix('a')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::{glyph_name_to_char, glyph_name_to_unicode};
    use hayro_cmap::BfString;

    fn map(name: &str) -> Option<String> {
        glyph_name_to_unicode(name, false).map(|unicode| match unicode {
            BfString::Char(c) => c.to_string(),
            BfString::String(s) => s,
        })
    }

    #[test]
    fn agl_specification_examples() {
        assert_eq!(map("Lcommaaccent").as_deref(), Some("\u{013B}"));
        assert_eq!(map("uni20AC0308").as_deref(), Some("\u{20AC}\u{0308}"));
        assert_eq!(map("u1040C").as_deref(), Some("\u{1040C}"));
        assert_eq!(map("uniD801DC0C"), None);
        assert_eq!(map("uni20ac"), None);
        assert_eq!(
            map("Lcommaaccent_uni20AC0308_u1040C.alternate").as_deref(),
            Some("\u{013B}\u{20AC}\u{0308}\u{1040C}")
        );
        assert_eq!(map("foo"), None);
        assert_eq!(map(".notdef"), None);
    }

    #[test]
    fn components() {
        assert_eq!(map("dalethatafpatah").as_deref(), Some("\u{05D3}\u{05B2}"));
        assert_eq!(map("hyphen.case").as_deref(), Some("-"));
        assert_eq!(map("f_f_l").as_deref(), Some("ffl"));
        assert_eq!(map("f_g102").as_deref(), Some("f"));
        assert_eq!(map("uni000A0020").as_deref(), Some("\n "));
        assert_eq!(map("u41"), None);
        assert_eq!(map("u110000"), None);
    }

    #[test]
    fn dingbat_names() {
        assert_eq!(map("a1"), None);
        assert_eq!(glyph_name_to_char("a1"), None);
        assert_eq!(
            glyph_name_to_unicode("a1", true),
            Some(BfString::Char('\u{2701}'))
        );
    }

    #[test]
    fn single_characters() {
        assert_eq!(glyph_name_to_char("A"), Some('A'));
        assert_eq!(glyph_name_to_char("circlecopyrt"), Some('\u{A9}'));
        assert_eq!(glyph_name_to_char("A.alt"), None);
        assert_eq!(glyph_name_to_char("f_i"), None);
    }
}
