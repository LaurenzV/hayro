use crate::object::{Object, ObjectIdentifier, Origin};
use crate::reader::Reader;
use core::fmt::{Debug, Display, Formatter};

/// A reference to an object.
#[derive(PartialEq, Eq, Debug, Clone, Copy, Hash)]
pub struct ObjRef {
    /// The object number.
    pub obj_number: u32,
    /// The generation number.
    pub gen_number: i32,
}

impl ObjRef {
    /// Create a new object reference.
    pub fn new(obj_number: u32, gen_number: i32) -> Self {
        Self {
            obj_number,
            gen_number,
        }
    }

    #[inline]
    pub(crate) fn read(r: &mut Reader<'_>) -> Option<Self> {
        r.attempt(|r| {
            let obj_number = r.read_integer()?;
            r.skip_white_spaces();
            let gen_number = r.read_integer()?;
            r.skip_white_spaces();
            r.forward_tag(b"R")?;

            Some(Self::new(obj_number, gen_number))
        })
    }
}

impl Display for ObjRef {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} {} R", self.obj_number, self.gen_number)
    }
}

impl From<ObjRef> for ObjectIdentifier {
    fn from(value: ObjRef) -> Self {
        Self::new(value.obj_number, value.gen_number)
    }
}

impl From<ObjectIdentifier> for ObjRef {
    fn from(value: ObjectIdentifier) -> Self {
        Self::new(value.obj_number, value.gen_number)
    }
}

/// Either an object or a reference to one.
#[derive(PartialEq, Eq)]
pub enum MaybeRef<T> {
    /// A reference to an object.
    Ref(ObjRef),
    /// An object.
    NotRef(T),
}

impl<T> MaybeRef<T> {
    /// If the object is an object reference, return it.
    pub fn as_obj_ref(&self) -> Option<ObjRef> {
        match self {
            Self::Ref(r) => Some(*r),
            Self::NotRef(_) => None,
        }
    }
}

impl<'a> MaybeRef<Object<'a>> {
    #[inline]
    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        if origin.has_refs()
            && let Some(obj_ref) = ObjRef::read(r)
        {
            return Some(Self::Ref(obj_ref));
        }

        Object::read(r, origin).map(Self::NotRef)
    }
}

impl<T> TryFrom<MaybeRef<T>> for ObjRef {
    type Error = ();

    fn try_from(value: MaybeRef<T>) -> Result<Self, Self::Error> {
        match value {
            MaybeRef::Ref(r) => Ok(r),
            MaybeRef::NotRef(_) => Err(()),
        }
    }
}

impl<T> Debug for MaybeRef<T>
where
    T: Debug,
{
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(r) => write!(f, "{r:?}"),
            Self::NotRef(nr) => write!(f, "{nr:?}"),
        }
    }
}

impl<T: Display> Display for MaybeRef<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ref(value) => Display::fmt(value, f),
            Self::NotRef(value) => Display::fmt(value, f),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::object::{MaybeRef, Number, ObjRef};
    use crate::reader::Reader;

    fn read(data: &str) -> Option<ObjRef> {
        ObjRef::read(&mut Reader::new(data.as_bytes()))
    }

    #[test]
    fn display() {
        assert_eq!(format!("{}", ObjRef::new(34, 1)), "34 1 R");
        assert_eq!(format!("{}", MaybeRef::NotRef(Number::from_i32(12))), "12");
    }

    #[test]
    fn ref_1() {
        assert_eq!(read("34 1 R").unwrap(), ObjRef::new(34, 1));
    }

    #[test]
    fn ref_trailing() {
        assert_eq!(read("256 0 R (hi)").unwrap(), ObjRef::new(256, 0));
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
            ObjRef::new(2_147_483_648, 0)
        );
        assert_eq!(read("4294967295 0 R").unwrap(), ObjRef::new(u32::MAX, 0));
    }

    #[test]
    fn ref_invalid_object_number() {
        for input in ["4294967296 0 R", "-1 0 R"] {
            assert!(read(input).is_none());
        }
    }
}
