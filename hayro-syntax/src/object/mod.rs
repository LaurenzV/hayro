//! Parsing and reading from PDF objects.

pub use crate::object::array::{Array, OwnedArray};
pub use crate::object::date::DateTime;
pub use crate::object::dict::{Dict, OwnedDict};
use crate::object::name::skip_name_like;
pub use crate::object::name::{Name, OwnedName};
pub use crate::object::null::Null;
pub use crate::object::number::Number;
pub(crate) use crate::object::origin::Origin;
pub use crate::object::rect::Rect;
pub use crate::object::r#ref::MaybeRef;
use crate::object::r#ref::read_ref;
use crate::object::stream::skip_stream_start;
pub use crate::object::stream::{OwnedStream, Stream};
pub use crate::object::string::{OwnedString, String};
use crate::reader::Reader;
use crate::xref::XRef;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};

mod date;
mod null;
mod number;
mod origin;
mod rect;
mod r#ref;
mod string;

pub(crate) mod name;

pub mod array;
pub mod dict;
pub mod stream;

/// A primitive PDF object.
#[derive(Debug, Clone, PartialEq, Hash)]
pub enum Object<'a> {
    /// A null object.
    Null(Null),
    /// A boolean object.
    Boolean(bool),
    /// A number object.
    Number(Number),
    /// A string object.
    String(String<'a>),
    /// A name object.
    Name(Name<'a>),
    /// A dict object.
    Dict(Dict<'a>),
    /// An array object.
    Array(Array<'a>),
    /// A stream object.
    Stream(Stream<'a>),
}

impl<'a> Object<'a> {
    /// Convert the object into a more specific type.
    #[inline]
    pub fn cast<T: FromObject<'a>>(self) -> Option<T> {
        T::from_object(self)
    }

    /// Return an owned copy of the object.
    pub fn to_owned(&self) -> OwnedObject {
        match self {
            Self::Null(value) => OwnedObject::Null(*value),
            Self::Boolean(value) => OwnedObject::Boolean(*value),
            Self::Number(value) => OwnedObject::Number(*value),
            Self::String(value) => OwnedObject::String(value.to_owned()),
            Self::Name(value) => OwnedObject::Name(value.to_owned()),
            Self::Dict(value) => OwnedObject::Dict(value.to_owned()),
            Self::Array(value) => OwnedObject::Array(value.to_owned()),
            Self::Stream(value) => OwnedObject::Stream(value.to_owned()),
        }
    }

    // Only indirect objects can be streams, so this reads just the dictionary of one.
    #[inline]
    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        r.attempt(|r| match r.peek_byte()? {
            b'n' => r.read_keyword(b"null").map(|()| Self::Null(Null)),
            b't' => r.read_keyword(b"true").map(|()| Self::Boolean(true)),
            b'f' => r.read_keyword(b"false").map(|()| Self::Boolean(false)),
            b'/' => Name::read(r).map(Self::Name),
            b'<' if r.peek_tag(b"<<").is_some() => Dict::read(r, origin).map(Self::Dict),
            b'<' | b'(' => String::read(r, origin).map(Self::String),
            b'.' | b'+' | b'-' | b'0'..=b'9' => Number::read(r).map(Self::Number),
            b'[' => Array::read(r, origin).map(Self::Array),
            // Lenient: skip stray keywords and closing delimiters, e.g. content operators
            // inside arrays.
            _ => skip_stray_token(r).map(|()| Self::Null(Null)),
        })
    }

    pub(crate) fn read_indirect(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let object = Self::read(r, origin)?;

        let Self::Dict(dict) = object else {
            return Some(object);
        };

        let mut data = r.clone();

        if skip_stream_start(&mut data).is_none() {
            return Some(Self::Dict(dict));
        }

        *r = data;

        Stream::read(r, dict, origin).map(Self::Stream)
    }

    pub(crate) fn skip(r: &mut Reader<'a>, refs: bool, depth: usize) -> Option<()> {
        r.attempt(|r| match r.peek_byte()? {
            b'/' => skip_name_like(r, true),
            b'<' if r.peek_tag(b"<<").is_some() => {
                Self::skip_container(r, refs, depth, b"<<", b">>")
            }
            b'<' | b'(' => string::skip(r),
            b'0'..=b'9' if refs && read_ref(r).is_some() => Some(()),
            b'.' | b'+' | b'-' | b'0'..=b'9' => number::skip(r),
            b'[' => Self::skip_container(r, refs, depth, b"[", b"]"),
            _ => Self::read(r, Origin::Detached).map(|_| ()),
        })
    }

    fn skip_container(
        r: &mut Reader<'a>,
        refs: bool,
        depth: usize,
        start: &[u8],
        end: &[u8],
    ) -> Option<()> {
        if depth >= MAX_OBJECT_NESTING_DEPTH {
            return None;
        }

        r.forward_tag(start)?;

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(end).is_some() {
                return Some(());
            }

            Self::skip(r, refs, depth + 1)?;
        }
    }
}

impl Display for Object<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Null(value) => Display::fmt(value, f),
            Self::Boolean(value) => Display::fmt(value, f),
            Self::Number(value) => Display::fmt(value, f),
            Self::String(value) => Display::fmt(value, f),
            Self::Name(value) => Display::fmt(value, f),
            Self::Dict(value) => Display::fmt(value, f),
            Self::Array(value) => Display::fmt(value, f),
            Self::Stream(value) => Display::fmt(value, f),
        }
    }
}

/// An owned PDF object.
#[derive(Clone, Debug, PartialEq, Hash)]
pub enum OwnedObject {
    /// A null object.
    Null(Null),
    /// A boolean object.
    Boolean(bool),
    /// A number object.
    Number(Number),
    /// A string object.
    String(OwnedString),
    /// A name object.
    Name(OwnedName),
    /// A dict object.
    Dict(OwnedDict),
    /// An array object.
    Array(OwnedArray),
    /// A stream object.
    Stream(OwnedStream),
}

impl OwnedObject {
    /// Return a read-only view of the object.
    pub fn view<'a>(&self, xref: &'a XRef) -> Object<'a> {
        self.view_with(Origin::file(xref))
    }

    fn view_with<'a>(&self, origin: Origin<'a>) -> Object<'a> {
        match self {
            Self::Null(value) => Object::Null(*value),
            Self::Boolean(value) => Object::Boolean(*value),
            Self::Number(value) => Object::Number(*value),
            Self::String(value) => Object::String(String::new(value.as_bytes().to_vec())),
            Self::Name(value) => Object::Name(Name::new(value.as_bytes().to_vec())),
            Self::Dict(value) => Object::Dict(Dict::from_owned(value.clone(), origin)),
            Self::Array(value) => Object::Array(Array::from_owned(value.clone(), origin)),
            Self::Stream(value) => Object::Stream(Stream::from_owned(value.clone(), origin)),
        }
    }
}

impl Display for OwnedObject {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Display::fmt(&self.view_with(Origin::Detached), f)
    }
}

/// A type that an object can be converted into.
pub trait FromObject<'a>: Sized {
    /// Convert the object, or return `None` if it has a different type.
    fn from_object(object: Object<'a>) -> Option<Self>;
}

impl<'a> FromObject<'a> for Object<'a> {
    #[inline]
    fn from_object(object: Self) -> Option<Self> {
        Some(object)
    }
}

/// A trait for objects that can be parsed from a simple byte stream.
pub trait FromBytes<'a>: Sized {
    /// Try to read the object from the given bytes.
    fn from_bytes(b: &'a [u8]) -> Option<Self>;
}

impl<'a, T: FromObject<'a>> FromBytes<'a> for T {
    fn from_bytes(b: &'a [u8]) -> Option<Self> {
        Object::read_indirect(&mut Reader::new(b), Origin::Detached)?.cast()
    }
}

/// An identifier for a PDF object.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct ObjectIdentifier {
    /// The object number.
    pub obj_number: u32,
    /// The generation number.
    pub gen_number: i32,
}

impl ObjectIdentifier {
    /// Create a new `ObjectIdentifier`.
    pub fn new(obj_number: u32, gen_number: i32) -> Self {
        Self {
            obj_number,
            gen_number,
        }
    }

    pub(crate) fn read_header(r: &mut Reader<'_>) -> Option<Self> {
        r.attempt(|r| {
            let obj_number = r.read_integer()?;
            r.skip_white_spaces_and_comments();
            let gen_number = r.read_integer()?;
            r.skip_white_spaces_and_comments();
            r.forward_tag(b"obj")?;

            Some(Self::new(obj_number, gen_number))
        })
    }
}

/// Return the dictionary of an object, and the stream if it is one.
pub fn dict_or_stream<'a, 'b>(
    obj: &'b Object<'a>,
) -> Option<(&'b Dict<'a>, Option<&'b Stream<'a>>)> {
    match obj {
        Object::Dict(dict) => Some((dict, None)),
        Object::Stream(stream) => Some((stream.dict(), Some(stream))),
        _ => None,
    }
}

pub(crate) fn skip_stray_token(r: &mut Reader<'_>) -> Option<()> {
    match r.peek_byte()? {
        b')' | b']' | b'{' | b'}' => r.read_byte().map(|_| ()),
        b'>' if r.peek_bytes(2) != Some(b">>") => r.read_byte().map(|_| ()),
        _ => skip_name_like(r, false),
    }
}

fn fmt_bytes(bytes: &[u8], f: &mut Formatter<'_>) -> core::fmt::Result {
    match core::str::from_utf8(bytes) {
        Ok(text) => Debug::fmt(text, f),
        Err(_) => write!(f, "b\"{}\"", bytes.escape_ascii()),
    }
}

const MAX_OBJECT_NESTING_DEPTH: usize = 512;

macro_rules! from_object {
    ($($variant:ident => $t:ty),* $(,)?) => {
        $(impl<'a> FromObject<'a> for $t {
            #[inline]
            fn from_object(object: Object<'a>) -> Option<Self> {
                match object {
                    Object::$variant(value) => Some(value),
                    _ => None,
                }
            }
        })*
    };
}

from_object!(
    Null => Null,
    Boolean => bool,
    Number => Number,
    String => String<'a>,
    Name => Name<'a>,
    Dict => Dict<'a>,
    Array => Array<'a>,
    Stream => Stream<'a>,
);

macro_rules! owned_from {
    ($($variant:ident => $t:ty),* $(,)?) => {
        $(impl From<$t> for OwnedObject {
            fn from(value: $t) -> Self {
                Self::$variant(value)
            }
        })*
    };
}

owned_from!(
    Null => Null,
    Boolean => bool,
    Number => Number,
    String => OwnedString,
    Name => OwnedName,
    Dict => OwnedDict,
    Array => OwnedArray,
    Stream => OwnedStream,
);

macro_rules! from_number {
    ($($t:ty, |$n:ident| $convert:expr;)*) => {
        $(impl FromObject<'_> for $t {
            #[inline]
            fn from_object(object: Object<'_>) -> Option<Self> {
                let $n = Number::from_object(object)?;
                $convert
            }
        })*
    };
}

from_number!(
    u8, |n| n.as_i64()?.try_into().ok();
    u16, |n| n.as_i64()?.try_into().ok();
    u32, |n| n.as_i64()?.try_into().ok();
    usize, |n| n.as_i64()?.try_into().ok();
    i32, |n| n.as_i64()?.try_into().ok();
    i64, |n| n.as_i64();
    f32, |n| Some(n.as_f32());
    f64, |n| Some(n.as_f64());
);

impl<'a, T: FromObject<'a> + Copy + Default, const N: usize> FromObject<'a> for [T; N] {
    fn from_object(object: Object<'a>) -> Option<Self> {
        let array = Array::from_object(object)?;
        let mut iter = array.iter::<T>();
        let mut values = [T::default(); N];

        for value in &mut values {
            *value = iter.next()?;
        }

        iter.next().is_none().then_some(values)
    }
}

impl<'a, T: FromObject<'a>> FromObject<'a> for Vec<T> {
    fn from_object(object: Object<'a>) -> Option<Self> {
        Some(Array::from_object(object)?.iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::object::{Array, Dict, FromBytes, Name, Null, Number, Object, Stream, String};

    fn object_impl(data: &[u8]) -> Option<Object<'_>> {
        Object::from_bytes(data)
    }

    #[test]
    fn deeply_nested_arrays() {
        let data = format!("{}0{}", "[".repeat(5000), "]".repeat(5000));
        assert!(object_impl(data.as_bytes()).is_none());
    }

    #[test]
    fn deeply_nested_dictionaries() {
        let data = format!("{}0{}", "<< /X ".repeat(5000), " >>".repeat(5000));
        assert!(object_impl(data.as_bytes()).is_none());
    }

    #[test]
    fn null() {
        assert!(matches!(object_impl(b"null").unwrap(), Object::Null(_)));
    }

    #[test]
    fn bool() {
        assert_eq!(object_impl(b"true"), Some(Object::Boolean(true)));
        assert_eq!(object_impl(b"false"), Some(Object::Boolean(false)));
        assert_eq!(object_impl(b"trueabdf"), None);
    }

    #[test]
    fn number() {
        assert!(matches!(object_impl(b"34.5").unwrap(), Object::Number(_)));
    }

    #[test]
    fn string_1() {
        assert!(matches!(object_impl(b"(Hi)").unwrap(), Object::String(_)));
    }

    #[test]
    fn string_2() {
        assert!(matches!(object_impl(b"<34>").unwrap(), Object::String(_)));
    }

    #[test]
    fn name() {
        assert!(matches!(object_impl(b"/Name").unwrap(), Object::Name(_)));
    }

    #[test]
    fn dict() {
        assert!(matches!(
            object_impl(b"<</Entry 45>>").unwrap(),
            Object::Dict(_)
        ));
    }

    #[test]
    fn array() {
        assert!(matches!(object_impl(b"[45]").unwrap(), Object::Array(_)));
    }

    #[test]
    fn stream() {
        assert!(matches!(
            object_impl(b"<< /Length 3 >> stream\nabc\nendstream").unwrap(),
            Object::Stream(_)
        ));
    }

    #[test]
    fn stream_in_dict() {
        let dict = Dict::from_bytes(b"<< /A << /Length 3 >> stream\nabc\nendstream >>").unwrap();

        assert!(dict.get::<Stream<'_>>(b"A").is_none());
    }

    #[test]
    fn display() {
        let cases: &[(&[u8], &str)] = &[
            (b"null", "null"),
            (b"true", "true"),
            (b"34.5", "34.5"),
            (b"(Hi)", "(Hi)"),
            (b"/Name", "/Name"),
            (b"[45]", "[45]"),
            (b"<</Entry 45>>", "<< /Entry 45 >>"),
            (b"<< /Length 3 >> stream\nabc\nendstream", "Stream (len: 3)"),
        ];

        for (input, expected) in cases {
            assert_eq!(format!("{}", object_impl(input).unwrap()), *expected);
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn object_sizes() {
        assert_eq!(size_of::<Object<'_>>(), 32);
        assert_eq!(size_of::<Array<'_>>(), 8);
        assert_eq!(size_of::<Dict<'_>>(), 8);
        assert_eq!(size_of::<Name<'_>>(), 24);
        assert_eq!(size_of::<Null>(), 0);
        assert_eq!(size_of::<Number>(), 16);
        assert_eq!(size_of::<Stream<'_>>(), 8);
        assert_eq!(size_of::<String<'_>>(), 24);
    }
}
