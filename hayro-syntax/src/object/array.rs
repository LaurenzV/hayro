//! Arrays.

use crate::object::{FromObject, MaybeRef, Object, Origin};
use crate::reader::Reader;
use core::fmt::{Debug, Display, Formatter};

/// An array of PDF objects.
#[derive(Clone)]
pub struct Array<'a> {
    data: &'a [u8],
    origin: Origin<'a>,
}

impl<'a> Array<'a> {
    /// Returns an iterator over the unresolved items of the array.
    pub fn raw_iter(&self) -> ArrayIter<'a> {
        ArrayIter {
            reader: Reader::new(self.data),
            origin: self.origin,
        }
    }

    /// Returns an iterator over the resolved items, ending at the first that isn't a `T`.
    pub fn iter<T: FromObject<'a>>(&self) -> impl Iterator<Item = T> + use<'a, T> {
        let mut iter = self.raw_iter();
        core::iter::from_fn(move || iter.next_as()).fuse()
    }

    /// Returns an iterator over the items in pairs, ending at the first that isn't a `T`.
    pub fn pairs<T: FromObject<'a>>(&self) -> impl Iterator<Item = (T, T)> + use<'a, T> {
        let mut iter = self.raw_iter();
        core::iter::from_fn(move || Some((iter.next_as()?, iter.next_as()?))).fuse()
    }

    /// Returns an iterator over the entries that resolve to `T`, skipping all others.
    pub fn filter_iter<T: FromObject<'a>>(&self) -> impl Iterator<Item = T> + use<'a, T> {
        let origin = self.origin;
        self.raw_iter()
            .filter_map(move |item| origin.resolve(item)?.cast())
    }

    /// Return the raw data of the array.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let bytes = r.span(|r| Self::skip(r, origin.has_refs(), 0))?;

        Some(Self {
            data: &bytes[1..bytes.len() - 1],
            origin,
        })
    }

    pub(super) fn skip(r: &mut Reader<'_>, refs: bool, depth: usize) -> Option<()> {
        if depth >= super::MAX_OBJECT_NESTING_DEPTH {
            return None;
        }

        r.forward_tag(b"[")?;

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(b"]").is_some() {
                return Some(());
            }

            Object::skip_nested(r, refs, depth + 1)?;
        }
    }
}

// Compares raw bytes, so white space matters.
impl PartialEq for Array<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl Debug for Array<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.raw_iter()).finish()
    }
}

impl Display for Array<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str("[")?;

        for (index, item) in self.raw_iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }

            Display::fmt(&item, f)?;
        }

        f.write_str("]")
    }
}

impl Default for Array<'_> {
    fn default() -> Self {
        Self {
            data: &[],
            origin: Origin::Detached,
        }
    }
}

/// An iterator over the items of an array.
pub struct ArrayIter<'a> {
    reader: Reader<'a>,
    origin: Origin<'a>,
}

impl<'a> ArrayIter<'a> {
    /// Resolve the next item and convert it to `T`.
    #[inline]
    pub fn next_as<T: FromObject<'a>>(&mut self) -> Option<T> {
        let item = self.next()?;
        self.origin.resolve(item)?.cast()
    }
}

impl<'a> Iterator for ArrayIter<'a> {
    type Item = MaybeRef<Object<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.reader.skip_white_spaces_and_comments();

        // Skipping accepts some items that can't be read.
        MaybeRef::read(&mut self.reader, self.origin)
    }
}

#[cfg(test)]
mod tests {
    use crate::object::Object;
    use crate::object::r#ref::{MaybeRef, ObjRef};
    use crate::object::{Array, FromBytes};

    fn array_impl(data: &[u8]) -> Option<Vec<Object<'_>>> {
        Array::from_bytes(data).map(|a| a.iter::<Object<'_>>().collect::<Vec<_>>())
    }

    fn array_ref_impl(data: &[u8]) -> Option<Vec<MaybeRef<Object<'_>>>> {
        Array::from_bytes(data).map(|a| a.raw_iter().collect::<Vec<_>>())
    }

    #[test]
    fn iterators_end_at_first_mismatch() {
        let array = Array::from_bytes(b"[1 /x 2 3]").unwrap();

        let mut items = array.iter::<i32>();
        assert_eq!(items.next(), Some(1));
        assert_eq!(items.next(), None);
        assert_eq!(items.next(), None);

        let mut pairs = array.pairs::<i32>();
        assert_eq!(pairs.next(), None);
        assert_eq!(pairs.next(), None);
    }

    #[test]
    fn empty_array_1() {
        let res = array_impl(b"[]").unwrap();
        assert!(res.is_empty());
    }

    #[test]
    fn empty_array_2() {
        let res = array_impl(b"[   \n]").unwrap();
        assert!(res.is_empty());
    }

    #[test]
    fn array_1() {
        let res = array_impl(b"[34]").unwrap();
        assert!(matches!(res[0], Object::Number(_)));
    }

    #[test]
    fn array_2() {
        let res = array_impl(b"[true  ]").unwrap();
        assert!(matches!(res[0], Object::Boolean(_)));
    }

    #[test]
    fn array_3() {
        let res = array_impl(b"[true \n false 34.564]").unwrap();
        assert!(matches!(res[0], Object::Boolean(_)));
        assert!(matches!(res[1], Object::Boolean(_)));
        assert!(matches!(res[2], Object::Number(_)));
    }

    #[test]
    fn array_4() {
        let res = array_impl(b"[(A string.) << /Hi 34.35 >>]").unwrap();
        assert!(matches!(res[0], Object::String(_)));
        assert!(matches!(res[1], Object::Dict(_)));
    }

    #[test]
    fn array_5() {
        let res = array_impl(b"[[32]  345.6]").unwrap();
        assert!(matches!(res[0], Object::Array(_)));
        assert!(matches!(res[1], Object::Number(_)));
    }

    #[test]
    fn array_with_ref() {
        let res = array_ref_impl(b"[345 34 5 R 34.0]").unwrap();
        assert!(matches!(res[0], MaybeRef::NotRef(Object::Number(_))));
        assert!(matches!(
            res[1],
            MaybeRef::Ref(ObjRef {
                obj_number: 34,
                gen_number: 5
            })
        ));
        assert!(matches!(res[2], MaybeRef::NotRef(Object::Number(_))));
    }

    #[test]
    fn malformed_ref_is_not_valid_array() {
        assert!(array_ref_impl(b"[8 0R]").is_none());
    }

    #[test]
    fn array_with_single_number_is_valid() {
        assert!(array_ref_impl(b"[345345345]").is_some());
    }

    #[test]
    fn array_with_comment() {
        let res = array_impl(b"[true % A comment \n false]").unwrap();
        assert!(matches!(res[0], Object::Boolean(_)));
        assert!(matches!(res[1], Object::Boolean(_)));
    }

    #[test]
    fn array_with_trailing() {
        let res = array_impl(b"[(Hi) /Test]trialing data").unwrap();
        assert!(matches!(res[0], Object::String(_)));
        assert!(matches!(res[1], Object::Name(_)));
    }

    #[test]
    fn array_repr() {
        let array = Array::from_bytes(b"[34]").unwrap();

        assert_eq!(format!("{array:?}"), "[Number(Number(Integer(34)))]");
    }

    #[test]
    fn display() {
        let array = Array::from_bytes(b"[  34 % comment\n /Test  [1   2] ]").unwrap();

        assert_eq!(format!("{array}"), "[34 /Test [1 2]]");
    }

    #[test]
    fn array_with_bare_number_sign_name() {
        let res = array_impl(b"[34 /quotedbl /# 37 /percent]").unwrap();
        assert_eq!(res.len(), 5);
        assert!(matches!(&res[2], Object::Name(name) if name.as_ref() == b"#"));
    }

    #[test]
    fn array_with_lone_plus() {
        let array = Array::from_bytes(b"[+ 1]").unwrap();
        assert_eq!(array.iter::<i32>().collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn filter_iter_skips_other_entries() {
        let array = Array::from_bytes(b"[1 /Name 2 99 0 R (3) 3]").unwrap();
        assert_eq!(
            array.filter_iter::<i32>().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn array_with_stray_delimiters() {
        let numbers = array_impl(b"[1 ) 2 } { > 3]")
            .unwrap()
            .into_iter()
            .filter_map(|o| o.cast::<i32>())
            .collect::<Vec<_>>();
        assert_eq!(numbers, vec![1, 2, 3]);
    }

    #[test]
    fn array_with_unclosed_dict_end() {
        assert!(Array::from_bytes(b"[1 2 >> 3]").is_none());
    }

    #[test]
    fn array_with_unreadable_item() {
        let _ = array_ref_impl(b"[true <<>>stream false]");
    }
}
