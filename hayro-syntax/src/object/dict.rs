//! Dictionaries.

use crate::object::{FromObject, MaybeRef, Name, ObjRef, Object, ObjectIdentifier, Origin};
use crate::reader::Reader;
use crate::sync::Arc;
use alloc::format;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};

/// The dictionary keys defined by the PDF specifications.
#[allow(missing_docs)]
pub mod keys;
/// The names defined as values by the PDF specifications.
#[allow(missing_docs)]
pub mod names;

const MAX_UNSORTED_LEN: usize = 16;

/// A PDF dictionary.
#[derive(Clone, Default)]
pub struct Dict<'a>(Option<Arc<Repr<'a>>>);

impl<'a> Dict<'a> {
    /// Create a new empty dictionary.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Get the raw bytes underlying to the dictionary.
    pub fn data(&self) -> &'a [u8] {
        self.0.as_ref().map_or(&[], |repr| repr.data)
    }

    /// Returns the number of entries in the dictionary.
    pub fn len(&self) -> usize {
        self.offsets().len()
    }

    /// Return whether the dictionary is empty.
    pub fn is_empty(&self) -> bool {
        self.offsets().is_empty()
    }

    /// Checks whether the dictionary contains an entry with a specific key.
    pub fn contains_key(&self, key: impl AsRef<[u8]>) -> bool {
        self.offset(key.as_ref()).is_some()
    }

    /// Return the value of a key, resolving references.
    #[inline]
    pub fn get<T: FromObject<'a>>(&self, key: impl AsRef<[u8]>) -> Option<T> {
        self.get_object(key.as_ref())?.cast()
    }

    /// Get the object reference linked to a key.
    pub fn get_ref(&self, key: impl AsRef<[u8]>) -> Option<ObjRef> {
        let offset = self.offset(key.as_ref())?;

        if !self.origin().has_refs() {
            return None;
        }

        ObjRef::read(&mut Reader::new(&self.data()[offset..]))
    }

    /// Return the unresolved value of a key.
    pub fn get_raw(&self, key: impl AsRef<[u8]>) -> Option<MaybeRef<'a>> {
        let offset = self.offset(key.as_ref())?;
        self.read_at(offset)
    }

    /// Returns an iterator over all keys in the dictionary, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = Name<'a>> + '_ {
        self.offsets().iter().map(|(key, _)| key.clone())
    }

    /// An iterator over all entries in the dictionary, sorted by key.
    pub fn entries(&self) -> impl Iterator<Item = (Name<'a>, MaybeRef<'a>)> + '_ {
        let mut entries = self.offsets().iter().collect::<Vec<_>>();
        entries.sort_by_key(|(name, _)| name.as_ref());
        entries.dedup_by_key(|(name, _)| name.as_ref());
        entries
            .into_iter()
            .filter_map(|(name, offset)| Some((name.clone(), self.read_at(*offset)?)))
    }

    /// Return the object identifier of the dict, if it's an indirect object.
    pub fn obj_id(&self) -> Option<ObjectIdentifier> {
        self.origin().id()
    }

    pub(crate) fn origin(&self) -> Origin<'a> {
        self.0.as_ref().map_or(Origin::Detached, |repr| repr.origin)
    }

    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let start = r.offset();
        r.forward_tag(b"<<")?;
        let offsets = Self::read_offsets(r, origin, start, b">>")?;

        Some(Self::new(r.range(start..r.offset())?, offsets, origin))
    }

    pub(crate) fn read_inline(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let start = r.offset();
        let mut offsets = Self::read_offsets(r, origin, start, b"ID")?;

        // Abbreviated keys take precedence over full ones.
        offsets.sort_by_key(|(name, _)| expand_key(name).is_none());

        for (name, _) in &mut offsets {
            if let Some(key) = expand_key(name) {
                *name = Name::new_unescaped(key);
            }
        }

        Some(Self::new(r.range(start..r.offset())?, offsets, origin))
    }

    pub(super) fn skip(r: &mut Reader<'_>, refs: bool, depth: usize) -> Option<()> {
        if depth >= super::MAX_OBJECT_NESTING_DEPTH {
            return None;
        }

        r.forward_tag(b"<<")?;

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(b">>").is_some() {
                return Some(());
            }

            // In case there is garbage in-between, be lenient and just try to skip it.
            Object::skip_nested(r, refs, depth + 1)?;
        }
    }

    fn new(data: &'a [u8], mut offsets: Vec<(Name<'a>, usize)>, origin: Origin<'a>) -> Self {
        if offsets.len() > MAX_UNSORTED_LEN {
            offsets.sort_by(|(a, _), (b, _)| a.as_ref().cmp(b.as_ref()));
            offsets.dedup_by(|(a, _), (b, _)| a.as_ref() == b.as_ref());
        }

        Self(Some(Arc::new(Repr {
            data,
            offsets,
            origin,
        })))
    }

    fn read_offsets(
        r: &mut Reader<'a>,
        origin: Origin<'a>,
        start: usize,
        end_tag: &[u8],
    ) -> Option<Vec<(Name<'a>, usize)>> {
        let refs = origin.has_refs();
        let mut offsets = Vec::with_capacity(8);

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(end_tag).is_some() {
                break;
            }

            let Some(name) = r.attempt(Name::read) else {
                if end_tag != b">>" {
                    return None;
                }

                // Lenient: skip garbage between entries (not in inline dicts).
                Object::skip_nested(r, refs, 1)?;
                continue;
            };

            r.skip_white_spaces_and_comments();
            offsets.push((name, r.offset() - start));
            Object::skip_nested(r, refs, 1)?;
        }

        Some(offsets)
    }

    fn get_object(&self, key: &[u8]) -> Option<Object<'a>> {
        self.origin().resolve(self.get_raw(key)?)
    }

    fn read_at(&self, offset: usize) -> Option<MaybeRef<'a>> {
        MaybeRef::read(&mut Reader::new(&self.data()[offset..]), self.origin())
    }

    fn offsets(&self) -> &[(Name<'a>, usize)] {
        self.0.as_ref().map_or(&[], |repr| &repr.offsets)
    }

    fn offset(&self, key: &[u8]) -> Option<usize> {
        let offsets = self.offsets();

        if offsets.len() <= MAX_UNSORTED_LEN {
            offsets
                .iter()
                .find(|(name, _)| name.as_ref() == key)
                .map(|(_, offset)| *offset)
        } else {
            let idx = offsets
                .binary_search_by(|(name, _)| name.as_ref().cmp(key))
                .ok()?;

            Some(offsets[idx].1)
        }
    }
}

// Compares raw bytes, so white space matters.
impl PartialEq for Dict<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.data() == other.data()
    }
}

impl Debug for Dict<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        let mut debug_struct = f.debug_struct("Dict");

        for (key, value) in self.entries() {
            debug_struct.field(&format!("{:?}", key.as_str()), &value);
        }

        debug_struct.finish()
    }
}

impl Display for Dict<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str("<<")?;

        for (key, value) in self.entries() {
            write!(f, " {key} {value}")?;
        }

        if !self.is_empty() {
            f.write_str(" ")?;
        }

        f.write_str(">>")
    }
}

struct Repr<'a> {
    data: &'a [u8],
    offsets: Vec<(Name<'a>, usize)>,
    origin: Origin<'a>,
}

fn expand_key(key: &[u8]) -> Option<&'static [u8]> {
    match key {
        keys::BPC => Some(keys::BITS_PER_COMPONENT),
        keys::CS => Some(keys::COLORSPACE),
        keys::D => Some(keys::DECODE),
        keys::DP => Some(keys::DECODE_PARMS),
        keys::F => Some(keys::FILTER),
        keys::H => Some(keys::HEIGHT),
        keys::IM => Some(keys::IMAGE_MASK),
        keys::I => Some(keys::INTERPOLATE),
        keys::L => Some(keys::LENGTH),
        keys::W => Some(keys::WIDTH),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::object::dict::Dict;
    use crate::object::dict::keys::{
        COLORSPACE, EXT_G_STATE, FONT, HEIGHT, PROC_SET, SUBTYPE, TYPE, VERSION, W, WIDTH,
    };
    use crate::object::string;
    use crate::object::{FromBytes, Number};
    use crate::object::{Name, ObjRef, Origin};
    use crate::reader::Reader;

    fn dict_impl(data: &[u8]) -> Option<Dict<'_>> {
        Dict::from_bytes(data)
    }

    #[test]
    fn empty_dict_1() {
        let dict_data = b"<<>>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 0);
    }

    #[test]
    fn empty_dict_2() {
        let dict_data = b"<<   \n >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 0);
    }

    #[test]
    fn dict_1() {
        let dict_data = b"<<  /Hi 34.0 >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
        assert!(dict.get::<Number>(Name::new_unescaped(b"Hi")).is_some());
    }

    #[test]
    fn dict_2() {
        let dict_data = b"<<  /Hi \n 34.0 /Second true >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 2);
        assert!(dict.get::<Number>(Name::new_unescaped(b"Hi")).is_some());
        assert!(dict.get::<bool>(Name::new_unescaped(b"Second")).is_some());
    }

    #[test]
    fn dict_complex() {
        let data = "<< /Type /Example
/Subtype /DictionaryExample
/Version 0.01
/IntegerItem 12
/StringItem ( a string )
/Subdictionary << /Item1 0.4
                /Item2 true
                /LastItem ( not ! )
                /VeryLastItem ( OK )
                >>
>>";

        let dict = Dict::from_bytes(data.as_bytes()).unwrap();
        assert_eq!(dict.len(), 6);
        assert!(dict.get::<Name<'_>>(TYPE).is_some());
        assert!(dict.get::<Name<'_>>(SUBTYPE).is_some());
        assert!(dict.get::<Number>(VERSION).is_some());
        assert!(
            dict.get::<i32>(Name::new_unescaped(b"IntegerItem"))
                .is_some()
        );
        assert!(
            dict.get::<string::String<'_>>(Name::new_unescaped(b"StringItem"))
                .is_some()
        );
        assert!(
            dict.get::<Dict<'_>>(Name::new_unescaped(b"Subdictionary"))
                .is_some()
        );
    }

    #[test]
    fn dict_with_trailing() {
        let dict_data = b"<<  /Hi 67.0  >>trailing data";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
    }

    #[test]
    fn dict_with_comment() {
        let dict_data = b"<<  /Hi % A comment \n 67.0 % Another comment \n >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
    }

    #[test]
    fn inline_dict() {
        let dict_data = b"/W 17 /H 17 /CS /RGB /BPC 8 /F [ /A85 /LZW ] ID ";

        let dict = Dict::read_inline(&mut Reader::new(dict_data), Origin::Content(None)).unwrap();

        assert_eq!(dict.len(), 5);
        assert_eq!(dict.get::<u32>(WIDTH), Some(17));
        assert!(!dict.contains_key(W));
    }

    #[test]
    fn inline_dict_prefers_abbreviated_keys() {
        for padding in ["", &"/A 1 ".repeat(20)] {
            let data = format!("{padding}/Width 1 /W 2 /H 3 /Height 4 ID");
            let dict = Dict::read_inline(&mut Reader::new(data.as_bytes()), Origin::Content(None))
                .unwrap();

            assert_eq!(dict.get::<u32>(WIDTH), Some(2));
            assert_eq!(dict.get::<u32>(HEIGHT), Some(3));
        }
    }

    #[test]
    fn dict_with_escaped_name() {
        let dict_data = b"<< /PANTONE#20104#20C 234 >>";
        let dict = dict_impl(dict_data).unwrap();

        assert!(dict.contains_key("PANTONE 104 C"));
    }

    #[test]
    fn garbage_in_between() {
        let dict_data = b"<< 
/ProcSet [ /PDF /Text ] 
/Font << /F4 31 0 R /F6 23 0 R >> 
/ExtGState << /GS2 14 0 R
2000
 /GS3 15 0 R >> 
/ColorSpace << /Cs5 13 0 R >> 
>> ";
        let dict = dict_impl(dict_data).unwrap();

        assert!(dict.contains_key(PROC_SET));
        assert!(dict.contains_key(FONT));
        assert!(dict.contains_key(EXT_G_STATE));
        assert!(dict.contains_key(COLORSPACE));

        let Some(dict) = dict.get::<Dict<'_>>(EXT_G_STATE) else {
            panic!("failed to parse ext g state");
        };

        assert_eq!(dict.get_ref("GS2"), Some(ObjRef::new(14, 0)));
        assert_eq!(dict.get_ref("GS3"), Some(ObjRef::new(15, 0)));
    }

    #[test]
    fn stray_delimiters_in_between() {
        let dict = dict_impl(b"<< /A 1 ) /B 2 ] } { > /C 3 R >>").unwrap();

        assert_eq!(dict.get::<i32>("A"), Some(1));
        assert_eq!(dict.get::<i32>("B"), Some(2));
        assert_eq!(dict.get::<i32>("C"), Some(3));
    }

    #[test]
    fn dict_repr() {
        let dict = Dict::from_bytes(b"<< /Hi 34 >>").unwrap();

        assert_eq!(
            format!("{dict:?}"),
            "Dict { \"Hi\": Number(Number(Integer(34))) }"
        );
    }

    #[test]
    fn display() {
        let dict = Dict::from_bytes(b"<< /B [1   2] % comment\n /A << /X   true >> >>").unwrap();

        assert_eq!(format!("{dict}"), "<< /A << /X true >> /B [1 2] >>");
        assert_eq!(format!("{}", Dict::empty()), "<<>>");
    }

    #[test]
    fn dict_with_unreadable_value() {
        let dict = Dict::from_bytes(b"<< /A <<>>stream /B true >>").unwrap();
        let _ = dict.entries().count();
        let _ = format!("{dict:?}");
    }

    #[test]
    fn many_keys_with_the_same_fx_hash() {
        let mut data = b"<<".to_vec();

        for i in 0..60_000 {
            data.extend(b"/\xd3\x08\xa3\x85\x88j?$");
            data.extend(format!("{i:08x} {i} ").into_bytes());
        }

        data.extend(b">>");
        dict_impl(&data).unwrap();
    }
}
