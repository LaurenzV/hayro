use crate::crypto::DecryptionTarget;
use crate::object::{Object, ObjectIdentifier};
use crate::xref::{ReadObject, XRef};
use alloc::borrow::Cow;

/// Where an object is read from.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum Origin<'a> {
    /// A content stream, which can't contain references.
    Content,
    /// Data without an xref table to resolve references with.
    #[default]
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
    pub(crate) fn id(self) -> Option<ObjectIdentifier> {
        match self {
            Self::File { id, .. } => id,
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn has_refs(self) -> bool {
        !matches!(self, Self::Content)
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

    pub(crate) fn decrypt<'b>(
        self,
        data: &'b [u8],
        target: DecryptionTarget<'_>,
    ) -> Option<Cow<'b, [u8]>> {
        match self {
            Self::File {
                xref, id: Some(id), ..
            } => xref.decrypt(id, data, target),
            _ => None,
        }
    }

    pub(crate) fn load(self, id: ObjectIdentifier, read: ReadObject<'a>) -> Option<Object<'a>> {
        match self {
            Self::File {
                xref,
                object_stream_depth,
                ..
            } => xref.load(id, object_stream_depth, read),
            _ => None,
        }
    }
}
