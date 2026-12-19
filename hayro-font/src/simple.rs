use crate::generated::{mac_expert, mac_os_roman, mac_roman, standard, win_ansi};
use hayro_cmap::{BfString, CMap};
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::{Array, Dict, Name, Object};
use rustc_hash::FxHashMap;

pub(crate) fn non_nul_to_unicode(to_unicode: Option<&CMap>, code: u32) -> Option<BfString> {
    to_unicode?
        .lookup_bf_string(code)
        // Some PDFs wrongly map codes to U+0000 in `ToUnicode`.
        .filter(|c| *c != BfString::Char('\0'))
}

#[derive(Debug)]
pub(crate) struct SimpleEncoding {
    base: Encoding,
    differences: FxHashMap<u8, String>,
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
                    Object::Number(num) => code = num.as_i64(),
                    Object::Name(name) => {
                        if let Ok(code) = code.try_into() {
                            differences.insert(code, name.as_str().to_string());
                        }
                        code += 1;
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
        if let Some(name) = self.differences.get(&code) {
            return Some(name);
        }

        match self.base {
            Encoding::BuiltIn => builtin(),
            base => base.map_code(code),
        }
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
            Self::MacRoman => mac_roman::get(code).or_else(|| mac_os_roman::get(code)),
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
