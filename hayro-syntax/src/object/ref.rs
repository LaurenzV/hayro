use crate::object::{FromObject, Object, ObjectIdentifier, Origin};
use crate::reader::Reader;
use crate::xref::{ReadObject, XRef};
use core::fmt::{Debug, Display, Formatter};
use core::hash::{Hash, Hasher};

/// A reference to an indirect object.
#[derive(Clone, Copy)]
pub struct Ref<'a> {
    id: ObjectIdentifier,
    xref: Option<&'a XRef>,
    /// How many object streams were being loaded when the reference was read.
    object_stream_depth: u8,
}

impl<'a> Ref<'a> {
    /// Return the identifier of the object.
    pub fn id(&self) -> ObjectIdentifier {
        self.id
    }

    /// Return the object, if it exists.
    #[inline]
    pub fn resolve<T: FromObject<'a>>(&self) -> Option<T> {
        self.resolve_with(Object::read_indirect)?.cast()
    }

    pub(crate) fn resolve_with(&self, read: ReadObject<'a>) -> Option<Object<'a>> {
        self.xref?.load(self.id, self.object_stream_depth, read)
    }

    pub(super) fn new(
        id: ObjectIdentifier,
        xref: Option<&'a XRef>,
        object_stream_depth: u8,
    ) -> Self {
        Self {
            id,
            xref,
            object_stream_depth,
        }
    }

    #[inline]
    pub(super) fn read_id(r: &mut Reader<'_>) -> Option<ObjectIdentifier> {
        r.attempt(|r| {
            let obj_number = r.read_integer()?;
            r.skip_white_spaces();
            let gen_number = r.read_integer()?;
            r.skip_white_spaces();
            r.forward_tag(b"R")?;

            Some(ObjectIdentifier::new(obj_number, gen_number))
        })
    }
}

impl PartialEq for Ref<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Hash for Ref<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl Debug for Ref<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Display::fmt(self, f)
    }
}

impl Display for Ref<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} {} R", self.id.obj_number, self.id.gen_number)
    }
}

/// Either an object or a reference to one.
#[derive(Clone, PartialEq, Hash)]
pub enum MaybeRef<'a> {
    /// A reference to an object.
    Ref(Ref<'a>),
    /// An object.
    NotRef(Object<'a>),
}

impl<'a> MaybeRef<'a> {
    /// Return the identifier of the object if this is a reference.
    pub fn ref_id(&self) -> Option<ObjectIdentifier> {
        match self {
            Self::Ref(r) => Some(r.id),
            Self::NotRef(_) => None,
        }
    }

    /// Return the object, following a reference.
    #[inline]
    pub fn resolve<T: FromObject<'a>>(self) -> Option<T> {
        match self {
            Self::Ref(r) => r.resolve(),
            Self::NotRef(object) => object.cast(),
        }
    }

    #[inline]
    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        if origin.has_refs()
            && let Some(id) = Ref::read_id(r)
        {
            return Some(Self::Ref(origin.reference(id)));
        }

        Object::read(r, origin).map(Self::NotRef)
    }
}

impl<'a> From<Ref<'a>> for MaybeRef<'a> {
    fn from(value: Ref<'a>) -> Self {
        Self::Ref(value)
    }
}

impl<'a, T: Into<Object<'a>>> From<T> for MaybeRef<'a> {
    fn from(value: T) -> Self {
        Self::NotRef(value.into())
    }
}

impl Debug for MaybeRef<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(r) => write!(f, "{r:?}"),
            Self::NotRef(nr) => write!(f, "{nr:?}"),
        }
    }
}

impl Display for MaybeRef<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(value) => Display::fmt(value, f),
            Self::NotRef(value) => Display::fmt(value, f),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::object::{MaybeRef, Number, Object, ObjectIdentifier, Ref};
    use crate::reader::Reader;

    fn read(data: &str) -> Option<ObjectIdentifier> {
        Ref::read_id(&mut Reader::new(data.as_bytes()))
    }

    #[test]
    fn display() {
        assert_eq!(
            format!("{}", Ref::new(ObjectIdentifier::new(34, 1), None, 0)),
            "34 1 R"
        );
        let number = Object::Number(Number::Integer(12));
        assert_eq!(format!("{}", MaybeRef::NotRef(number)), "12");
    }

    #[test]
    fn ref_1() {
        assert_eq!(read("34 1 R").unwrap(), ObjectIdentifier::new(34, 1));
    }

    #[test]
    fn ref_trailing() {
        assert_eq!(read("256 0 R (hi)").unwrap(), ObjectIdentifier::new(256, 0));
    }

    #[test]
    fn ref_invalid_1() {
        assert!(read("256 R").is_none());
    }

    #[test]
    fn ref_invalid_2() {
        assert!(read("256 257").is_none());
    }

    #[test]
    fn ref_above_i32_max() {
        assert_eq!(
            read("2147483648 0 R").unwrap(),
            ObjectIdentifier::new(2_147_483_648, 0)
        );
        assert_eq!(
            read("4294967295 0 R").unwrap(),
            ObjectIdentifier::new(u32::MAX, 0)
        );
    }

    #[test]
    fn ref_invalid_object_number() {
        for input in ["4294967296 0 R", "-1 0 R"] {
            assert!(read(input).is_none());
        }
    }
}
