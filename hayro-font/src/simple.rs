use crate::generated::{mac_expert, mac_roman, standard, win_ansi};
use hayro_cmap::{BfString, CMap};
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::dict::names::*;
use hayro_syntax::object::{Array, Dict, Name, Object};
use rustc_hash::FxHashMap;
use std::cell::OnceCell;

#[derive(Debug)]
pub(crate) struct SimpleEncoding {
    base: Encoding,
    differences: FxHashMap<u8, Vec<u8>>,
}

impl SimpleEncoding {
    pub(crate) fn new(dict: &Dict<'_>) -> Self {
        let Some(encoding_dict) = dict.get::<Dict<'_>>(ENCODING) else {
            return Self {
                base: Encoding::from_dict(dict, ENCODING),
                differences: FxHashMap::default(),
            };
        };

        let mut differences = FxHashMap::default();

        if let Some(array) = encoding_dict.get::<Array<'_>>(DIFFERENCES) {
            let mut code = 0_i64;

            for obj in array.iter::<Object<'_>>() {
                match obj {
                    Object::Number(num) => code = num.as_i64().unwrap_or(code),
                    Object::Name(name) => {
                        if let Ok(code) = code.try_into() {
                            differences.insert(code, name.to_vec());
                        }
                        code = code.saturating_add(1);
                    }
                    _ => {}
                }
            }
        }

        Self {
            base: Encoding::from_dict(&encoding_dict, BASE_ENCODING),
            differences,
        }
    }

    pub(crate) fn with_builtin_base(self) -> Self {
        Self {
            base: Encoding::BuiltIn,
            ..self
        }
    }

    pub(crate) fn is_builtin(&self) -> bool {
        self.base == Encoding::BuiltIn
    }

    pub(crate) fn glyph_name<'a>(
        &'a self,
        code: u8,
        builtin: impl FnOnce() -> Option<&'a str>,
    ) -> Option<&'a str> {
        match self.differences.get(&code) {
            // Font programs and glyph lists don't have such names.
            Some(name) => Some(str::from_utf8(name).unwrap_or(".notdef")),
            None => self.base_glyph_name(code, builtin),
        }
    }

    pub(crate) fn glyph_name_bytes<'a>(
        &'a self,
        code: u8,
        builtin: impl FnOnce() -> Option<&'a str>,
    ) -> Option<&'a [u8]> {
        match self.differences.get(&code) {
            Some(name) => Some(name),
            None => self.base_glyph_name(code, builtin).map(str::as_bytes),
        }
    }

    fn base_glyph_name<'a>(
        &self,
        code: u8,
        builtin: impl FnOnce() -> Option<&'a str>,
    ) -> Option<&'a str> {
        match self.base {
            Encoding::BuiltIn => builtin(),
            base => base.map_code(code),
        }
    }

    /// If `code` was overridden in `/Differences`, returns the base encoding's glyph name
    /// for fallback Unicode lookup when the `/Differences` name has no Unicode value.
    pub(crate) fn base_name_for_difference(&self, code: u8) -> Option<&'static str> {
        self.differences
            .contains_key(&code)
            .then(|| self.base.map_code(code))
            .flatten()
    }
}

#[derive(Debug)]
pub(crate) struct CodeCache<T>(Box<[OnceCell<T>; 256]>);

impl<T: Copy> CodeCache<T> {
    pub(crate) fn new() -> Self {
        Self(Box::new([const { OnceCell::new() }; 256]))
    }

    pub(crate) fn get(&self, code: u8, lookup: impl FnOnce() -> T) -> T {
        *self.0[usize::from(code)].get_or_init(lookup)
    }
}

#[derive(Debug)]
pub(crate) struct Widths {
    values: Option<Box<[Option<f32>; 256]>>,
    missing: f32,
}

impl Widths {
    pub(crate) fn new(dict: &Dict<'_>, descriptor: &Dict<'_>) -> Option<Self> {
        let missing = descriptor.get::<f32>(MISSING_WIDTH).unwrap_or(0.0);

        let (Some(first), Some(last), Some(array)) = (
            dict.get::<usize>(FIRST_CHAR),
            dict.get::<usize>(LAST_CHAR),
            dict.get::<Array<'_>>(WIDTHS),
        ) else {
            return Some(Self {
                values: None,
                missing,
            });
        };

        let count = last.checked_sub(first)?.checked_add(1)?;
        let mut values = Box::new([None; 256]);

        for (slot, width) in values
            .iter_mut()
            .skip(first)
            .zip(array.iter::<f32>().take(count))
        {
            *slot = Some(width);
        }

        Some(Self {
            values: Some(values),
            missing,
        })
    }

    pub(crate) fn get(&self, code: u8) -> Option<f32> {
        let values = self.values.as_ref()?;

        Some(values[usize::from(code)].unwrap_or(self.missing))
    }

    pub(crate) fn explicit(&self, code: u8) -> Option<f32> {
        self.values.as_ref()?[usize::from(code)]
    }

    pub(crate) fn missing(&self) -> f32 {
        self.missing
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    Standard,
    MacRoman,
    WinAnsi,
    MacExpert,
    BuiltIn,
}

impl Encoding {
    pub(crate) fn map_code(self, code: u8) -> Option<&'static str> {
        if code == 0 {
            return Some(".notdef");
        }
        match self {
            Self::Standard => standard::get(code),
            Self::MacRoman => mac_roman::get(code),
            Self::WinAnsi => win_ansi::get(code),
            Self::MacExpert => mac_expert::get(code),
            Self::BuiltIn => None,
        }
    }

    fn from_dict(dict: &Dict<'_>, key: &[u8]) -> Self {
        match dict.get::<Name<'_>>(key).as_deref() {
            Some(WIN_ANSI_ENCODING) => Self::WinAnsi,
            Some(MAC_ROMAN_ENCODING) => Self::MacRoman,
            Some(MAC_EXPERT_ENCODING) => Self::MacExpert,
            Some(STANDARD_ENCODING) => Self::Standard,
            _ => Self::BuiltIn,
        }
    }
}

pub(crate) fn non_nul_to_unicode(to_unicode: Option<&CMap>, code: u32) -> Option<BfString> {
    to_unicode?
        .lookup_bf_string(code)
        // Some PDFs wrongly map codes to U+0000 in `ToUnicode`.
        .filter(|c| *c != BfString::Char('\0'))
}

#[cfg(test)]
mod tests {
    use super::{SimpleEncoding, Widths};
    use hayro_syntax::Pdf;
    use hayro_syntax::object::Dict;
    use hayro_syntax::object::dict::keys::FONT;
    use hayro_test_support::{PdfBuilder, check_peak_memory};

    fn pdf_with_font(font: &str) -> Pdf {
        let builder = PdfBuilder::new().page(&format!("/Font << {font} >>"));

        Pdf::new(builder.build()).unwrap()
    }

    fn widths(font: &str) -> Widths {
        let pdf = pdf_with_font(font);
        let dict = pdf.page(0).unwrap().raw().get::<Dict<'_>>(FONT).unwrap();

        Widths::new(&dict, &dict).unwrap()
    }

    #[test]
    fn widths_are_indexed_by_code() {
        let widths = widths("/FirstChar 254 /LastChar 256 /Widths [100 200 300]");

        assert_eq!(widths.explicit(253), None);
        assert_eq!(widths.explicit(254), Some(100.0));
        assert_eq!(widths.explicit(255), Some(200.0));
    }

    #[test]
    fn widths_with_huge_first_char() {
        let font = "/FirstChar 1000000 /LastChar 1000000 /Widths [100]";
        let widths = check_peak_memory(100_000, || widths(font));

        assert!((0..=255).all(|code| widths.explicit(code).is_none()));
    }

    #[test]
    fn differences_after_huge_code() {
        let pdf = pdf_with_font("/Encoding << /Differences [9223372036854775807 /a /b] >>");
        let dict = pdf.page(0).unwrap().raw().get::<Dict<'_>>(FONT).unwrap();
        let encoding = SimpleEncoding::new(&dict);

        assert_eq!(encoding.glyph_name(255, || None), None);
    }
}
