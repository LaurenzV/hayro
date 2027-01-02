//! Arrays.

use crate::object::{FromObject, MaybeRef, Object, Origin, OwnedObject};
use crate::reader::Reader;
use crate::sync::Arc;
use crate::xref::XRef;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};
use core::hash::{Hash, Hasher};

/// An array of PDF objects.
#[derive(Clone)]
pub struct Array<'a>(Arc<Repr<'a>>);

impl<'a> Array<'a> {
    /// Return the item at an index, resolving references.
    pub fn get<T: FromObject<'a>>(&self, index: usize) -> Option<T> {
        self.get_raw(index)?.resolve(self.0.origin)
    }

    /// Return the unresolved item at an index.
    #[inline]
    pub fn get_raw(&self, index: usize) -> Option<MaybeRef<Object<'a>>> {
        match &self.0.source {
            Source::Borrowed { data, offsets } => {
                let offset = *offsets.get(index)?;

                MaybeRef::read(&mut Reader::new(&data[offset..]), self.0.origin)
            }
            Source::Owned(array) => Some(array.get(index)?.view_with(self.0.origin)),
        }
    }

    /// Returns an iterator over the unresolved items of the array.
    pub fn items(&self) -> ArrayIter<'a> {
        ArrayIter {
            array: self.clone(),
            index: 0,
        }
    }

    /// Returns an iterator over the resolved items, ending at the first that isn't a `T`.
    pub fn iter<T: FromObject<'a>>(&self) -> impl Iterator<Item = T> + use<'a, T> {
        let mut iter = self.items();
        core::iter::from_fn(move || iter.next_as()).fuse()
    }

    /// Returns an iterator over the items in pairs, ending at the first that isn't a `T`.
    pub fn pairs<T: FromObject<'a>>(&self) -> impl Iterator<Item = (T, T)> + use<'a, T> {
        let mut iter = self.items();
        core::iter::from_fn(move || Some((iter.next_as()?, iter.next_as()?))).fuse()
    }

    /// Returns an iterator over the entries that resolve to `T`, skipping all others.
    pub fn filter_iter<T: FromObject<'a>>(&self) -> impl Iterator<Item = T> + use<'a, T> {
        let origin = self.0.origin;

        self.items().filter_map(move |item| item.resolve(origin))
    }

    /// Return an owned copy of the array.
    pub fn to_owned(&self) -> OwnedArray {
        if let Source::Owned(array) = &self.0.source {
            return array.clone();
        }

        let mut array = OwnedArray::default();

        for item in self.items() {
            array.push(item.to_owned());
        }

        array
    }

    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let start = r.offset();
        let refs = origin.has_refs();
        let mut offsets = Vec::new();
        r.forward_tag(b"[")?;

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(b"]").is_some() {
                break;
            }

            offsets.push(r.offset() - start);
            Object::skip(r, refs, 1)?;
        }

        Some(Self(Arc::new(Repr {
            source: Source::Borrowed {
                data: r.range(start..r.offset())?,
                offsets,
            },
            origin,
        })))
    }

    pub(super) fn from_owned(array: OwnedArray, origin: Origin<'a>) -> Self {
        Self(Arc::new(Repr {
            source: Source::Owned(array),
            origin,
        }))
    }
}

impl PartialEq for Array<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.items().eq(other.items())
    }
}

// Equal arrays can have different hashes, since only the hash depends on the exact bytes. This rules
// out implementing `Eq`.
impl Hash for Array<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0.source {
            Source::Borrowed { data, .. } => data.hash(state),
            Source::Owned(array) => array.hash(state),
        }
    }
}

impl Debug for Array<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.items()).finish()
    }
}

impl Display for Array<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str("[")?;

        for (index, item) in self.items().enumerate() {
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
        Self(Arc::new(Repr {
            source: Source::Borrowed {
                data: &[],
                offsets: Vec::new(),
            },
            origin: Origin::Detached,
        }))
    }
}

/// An iterator over the items of an array.
pub struct ArrayIter<'a> {
    array: Array<'a>,
    index: usize,
}

impl<'a> ArrayIter<'a> {
    /// Resolve the next item and convert it to `T`.
    #[inline]
    pub fn next_as<T: FromObject<'a>>(&mut self) -> Option<T> {
        self.next()?.resolve(self.array.0.origin)
    }
}

impl<'a> Iterator for ArrayIter<'a> {
    type Item = MaybeRef<Object<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let item = self.array.get_raw(self.index)?;
        self.index += 1;

        Some(item)
    }
}

/// An owned PDF array.
#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct OwnedArray(Arc<Vec<MaybeRef<OwnedObject>>>);

impl OwnedArray {
    /// Create an array from its items.
    pub fn new(items: Vec<MaybeRef<OwnedObject>>) -> Self {
        Self(Arc::new(items))
    }

    /// Return a read-only view of the array.
    pub fn view<'a>(&self, xref: &'a XRef) -> Array<'a> {
        Array::from_owned(self.clone(), Origin::file(xref))
    }

    /// Returns the number of items in the array.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the array is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Return the item at an index.
    pub fn get(&self, index: usize) -> Option<&MaybeRef<OwnedObject>> {
        self.0.get(index)
    }

    /// Return a mutable reference to the item at an index.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut MaybeRef<OwnedObject>> {
        Arc::make_mut(&mut self.0).get_mut(index)
    }

    /// Append an item to the array.
    pub fn push(&mut self, item: impl Into<MaybeRef<OwnedObject>>) {
        Arc::make_mut(&mut self.0).push(item.into());
    }

    /// Remove the last item of the array and return it.
    pub fn pop(&mut self) -> Option<MaybeRef<OwnedObject>> {
        Arc::make_mut(&mut self.0).pop()
    }

    /// Returns an iterator over the items of the array.
    pub fn iter(&self) -> impl Iterator<Item = &MaybeRef<OwnedObject>> {
        self.0.iter()
    }
}

impl Display for OwnedArray {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Display::fmt(&Array::from_owned(self.clone(), Origin::Detached), f)
    }
}

struct Repr<'a> {
    source: Source<'a>,
    origin: Origin<'a>,
}

enum Source<'a> {
    Borrowed { data: &'a [u8], offsets: Vec<usize> },
    Owned(OwnedArray),
}

#[cfg(test)]
mod tests {
    use crate::object::Object;
    use crate::object::ObjectIdentifier;
    use crate::object::r#ref::MaybeRef;
    use crate::object::{Array, FromBytes};

    fn array_impl(data: &[u8]) -> Option<Vec<Object<'_>>> {
        Array::from_bytes(data).map(|a| a.iter::<Object<'_>>().collect::<Vec<_>>())
    }

    fn array_ref_impl(data: &[u8]) -> Option<Vec<MaybeRef<Object<'_>>>> {
        Array::from_bytes(data).map(|a| a.items().collect::<Vec<_>>())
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
    fn get() {
        let array = Array::from_bytes(b"[1 % 2\n [3 4] /Name]").unwrap();

        assert_eq!(array.get::<i32>(0), Some(1));
        assert_eq!(array.get::<Array<'_>>(1).unwrap().get(1), Some(4));
        assert_eq!(array.get::<i32>(2), None);
        assert!(array.get_raw(2).is_some());
        assert!(array.get_raw(3).is_none());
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
        assert_eq!(res[1].ref_id(), Some(ObjectIdentifier::new(34, 5)));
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

        assert_eq!(format!("{array:?}"), "[Number(Integer(34))]");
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
