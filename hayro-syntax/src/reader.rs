use crate::crypto::DecryptionTarget;
use crate::object::{ObjRef, ObjectIdentifier, ObjectLike};
use crate::trivia::{is_white_space_character, skip_comment};
use crate::xref::XRef;
use alloc::vec::Vec;

pub use crate::byte_reader::Reader;

/// Extension trait for the `Reader` struct.
pub trait ReaderExt<'a> {
    fn read<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T>;
    fn read_with_context<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T>;
    fn read_without_context<T: Readable<'a>>(&mut self) -> Option<T>;
    fn read_indirect<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T>;
    fn skip<T: Skippable>(&mut self, is_content_stream: bool) -> Option<&'a [u8]>;
    fn skip_with_depth<T: Skippable>(
        &mut self,
        is_content_stream: bool,
        depth: usize,
    ) -> Option<&'a [u8]>;
    fn skip_white_spaces(&mut self);
    fn read_white_space(&mut self) -> Option<()>;
    fn read_eol(&mut self) -> Option<()>;
    fn skip_white_spaces_and_comments(&mut self);
}

impl<'a> ReaderExt<'a> for Reader<'a> {
    #[inline]
    fn read<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T> {
        let old_offset = self.offset;

        T::read(self, origin).or_else(|| {
            self.offset = old_offset;

            None
        })
    }

    #[inline]
    fn read_with_context<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T> {
        self.read::<T>(origin)
    }

    #[inline]
    fn read_without_context<T: Readable<'a>>(&mut self) -> Option<T> {
        self.read::<T>(Origin::Content)
    }

    #[inline]
    fn read_indirect<T: Readable<'a>>(&mut self, origin: Origin<'a>) -> Option<T> {
        let old_offset = self.offset;

        T::read_indirect(self, origin).or_else(|| {
            self.offset = old_offset;

            None
        })
    }

    #[inline]
    fn skip<T: Skippable>(&mut self, is_content_stream: bool) -> Option<&'a [u8]> {
        self.skip_with_depth::<T>(is_content_stream, 0)
    }

    #[inline]
    fn skip_with_depth<T: Skippable>(
        &mut self,
        is_content_stream: bool,
        depth: usize,
    ) -> Option<&'a [u8]> {
        let old_offset = self.offset;

        T::skip_with_depth(self, is_content_stream, depth).or_else(|| {
            self.offset = old_offset;
            None
        })?;

        self.data.get(old_offset..self.offset)
    }

    #[inline]
    fn skip_white_spaces(&mut self) {
        while let Some(b) = self.peek_byte() {
            if is_white_space_character(b) {
                self.forward();
            } else {
                return;
            }
        }
    }

    #[inline]
    fn read_white_space(&mut self) -> Option<()> {
        if is_white_space_character(self.peek_byte()?) {
            let w = self.read_byte()?;

            if w == b'\r' && self.peek_byte().is_some_and(|b| b == b'\n') {
                self.read_byte()?;
            }

            return Some(());
        }

        None
    }

    #[inline]
    fn read_eol(&mut self) -> Option<()> {
        match self.peek_byte()? {
            b'\n' => self.forward(),
            b'\r' => {
                self.forward();
                let _ = self.forward_if(|b| b == b'\n');
            }
            _ => return None,
        }

        Some(())
    }

    #[inline]
    fn skip_white_spaces_and_comments(&mut self) {
        while let Some(b) = self.peek_byte() {
            if is_white_space_character(b) {
                self.forward();
            } else if b == b'%' {
                skip_comment(self);
            } else {
                return;
            }
        }
    }
}

/// Where an object is read from.
#[derive(Clone, Copy, Debug)]
pub enum Origin<'a> {
    /// A content stream, which can't contain references.
    Content,
    /// Data without an xref table to resolve references with.
    Detached,
    /// A PDF file.
    File {
        xref: &'a XRef,
        /// The indirect object that is being read, if any.
        id: Option<ObjectIdentifier>,
        in_object_stream: bool,
        /// How many object streams are currently being loaded.
        object_stream_depth: u8,
    },
}

impl<'a> Origin<'a> {
    pub(crate) fn file(xref: &'a XRef) -> Self {
        Self::File {
            xref,
            id: None,
            in_object_stream: false,
            object_stream_depth: 0,
        }
    }

    #[inline]
    pub(crate) fn with_id(mut self, new_id: ObjectIdentifier) -> Self {
        if let Self::File { id, .. } = &mut self {
            *id = Some(new_id);
        }

        self
    }

    #[inline]
    pub(crate) fn id(self) -> Option<ObjectIdentifier> {
        match self {
            Self::File { id, .. } => id,
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn in_content_stream(self) -> bool {
        matches!(self, Self::Content)
    }

    pub(crate) fn resolve<T: ObjectLike<'a>>(self, obj_ref: ObjRef) -> Option<T> {
        match self {
            Self::File {
                xref,
                object_stream_depth,
                ..
            } => xref.load(obj_ref.into(), object_stream_depth),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn is_encrypted(self) -> bool {
        match self {
            // Strings in object streams aren't encrypted individually.
            Self::File {
                xref,
                id: Some(_),
                in_object_stream: false,
                ..
            } => xref.is_encrypted(),
            _ => false,
        }
    }

    pub(crate) fn decrypt(self, data: &[u8], target: DecryptionTarget<'_>) -> Option<Vec<u8>> {
        match self {
            Self::File {
                xref, id: Some(id), ..
            } => xref.decrypt(id, data, target),
            _ => None,
        }
    }
}

pub trait Readable<'a>: Sized {
    fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self>;
    fn read_indirect(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        Self::read(r, origin)
    }
    fn from_bytes_impl(b: &'a [u8]) -> Option<Self> {
        let mut r = Reader::new(b);
        Self::read_indirect(&mut r, Origin::Detached)
    }
}

pub trait Skippable {
    fn skip(r: &mut Reader<'_>, is_content_stream: bool) -> Option<()>;

    fn skip_with_depth(r: &mut Reader<'_>, is_content_stream: bool, _: usize) -> Option<()> {
        Self::skip(r, is_content_stream)
    }
}
