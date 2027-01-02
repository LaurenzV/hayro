use crate::object::{FromObject, Object, ObjectIdentifier, Origin, OwnedObject};
use crate::reader::Reader;
use core::fmt::{Debug, Display, Formatter};

/// Either an object or a reference to one.
#[derive(Clone, PartialEq, Hash)]
pub enum MaybeRef<T> {
    /// The identifier of the object that is being referred to.
    Ref(ObjectIdentifier),
    /// An object.
    NotRef(T),
}

impl<T> MaybeRef<T> {
    /// Return the identifier of the object if this is a reference.
    pub fn ref_id(&self) -> Option<ObjectIdentifier> {
        match self {
            Self::Ref(id) => Some(*id),
            Self::NotRef(_) => None,
        }
    }
}

impl<'a> MaybeRef<Object<'a>> {
    /// Return an owned copy of the object or reference.
    pub fn to_owned(&self) -> MaybeRef<OwnedObject> {
        match self {
            Self::Ref(id) => MaybeRef::Ref(*id),
            Self::NotRef(object) => MaybeRef::NotRef(object.to_owned()),
        }
    }

    #[inline]
    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        if origin.has_refs()
            && let Some(id) = read_ref(r)
        {
            return Some(Self::Ref(id));
        }

        Object::read(r, origin).map(Self::NotRef)
    }

    #[inline]
    pub(super) fn resolve<T: FromObject<'a>>(self, origin: Origin<'a>) -> Option<T> {
        match self {
            Self::Ref(id) => origin
                .load(id, |r, origin| Object::read_indirect(r, origin))?
                .cast(),
            Self::NotRef(object) => object.cast(),
        }
    }
}

impl MaybeRef<OwnedObject> {
    pub(super) fn view_with<'a>(&self, origin: Origin<'a>) -> MaybeRef<Object<'a>> {
        match self {
            Self::Ref(id) => MaybeRef::Ref(*id),
            Self::NotRef(object) => MaybeRef::NotRef(object.view_with(origin)),
        }
    }
}

impl From<ObjectIdentifier> for MaybeRef<OwnedObject> {
    fn from(value: ObjectIdentifier) -> Self {
        Self::Ref(value)
    }
}

impl<T: Into<OwnedObject>> From<T> for MaybeRef<OwnedObject> {
    fn from(value: T) -> Self {
        Self::NotRef(value.into())
    }
}

impl<T: Debug> Debug for MaybeRef<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(id) => fmt_ref(*id, f),
            Self::NotRef(object) => Debug::fmt(object, f),
        }
    }
}

impl<T: Display> Display for MaybeRef<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(id) => fmt_ref(*id, f),
            Self::NotRef(object) => Display::fmt(object, f),
        }
    }
}

#[inline]
pub(super) fn read_ref(r: &mut Reader<'_>) -> Option<ObjectIdentifier> {
    r.attempt(|r| {
        let obj_number = r.read_integer()?;
        r.skip_white_spaces();
        let gen_number = r.read_integer()?;
        r.skip_white_spaces();
        r.forward_tag(b"R")?;

        Some(ObjectIdentifier::new(obj_number, gen_number))
    })
}

fn fmt_ref(id: ObjectIdentifier, f: &mut Formatter<'_>) -> core::fmt::Result {
    write!(f, "{} {} R", id.obj_number, id.gen_number)
}

#[cfg(test)]
mod tests {
    use super::read_ref;
    use crate::object::{MaybeRef, Number, ObjectIdentifier};
    use crate::reader::Reader;

    fn read(data: &str) -> Option<ObjectIdentifier> {
        read_ref(&mut Reader::new(data.as_bytes()))
    }

    #[test]
    fn display() {
        let reference = MaybeRef::<Number>::Ref(ObjectIdentifier::new(34, 1));

        assert_eq!(format!("{reference}"), "34 1 R");
        assert_eq!(format!("{}", MaybeRef::NotRef(Number::Integer(12))), "12");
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
