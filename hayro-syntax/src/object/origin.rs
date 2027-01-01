use crate::crypto::DecryptionTarget;
use crate::filter::DecodeBudget;
use crate::object::{MaybeRef, Object, ObjectIdentifier};
use crate::xref::{ReadObject, XRef};
use alloc::vec::Vec;

/// Where an object is read from.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Origin<'a> {
    /// A content stream, which can't contain references, with the decode budget of its document.
    Content(Option<&'a DecodeBudget>),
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
    pub(crate) fn id(self) -> Option<ObjectIdentifier> {
        match self {
            Self::File { id, .. } => id,
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn has_refs(self) -> bool {
        !matches!(self, Self::Content(_))
    }

    #[inline]
    pub(crate) fn resolve(self, object: MaybeRef<'a>) -> Option<Object<'a>> {
        self.resolve_with(object, Object::read_indirect)
    }

    pub(crate) fn resolve_direct(self, object: MaybeRef<'a>) -> Option<Object<'a>> {
        self.resolve_with(object, Object::read)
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

    pub(crate) fn decode_budget(self) -> Option<&'a DecodeBudget> {
        match self {
            Self::File { xref, .. } => Some(xref.decode_budget()),
            Self::Content(budget) => budget,
            Self::Detached => None,
        }
    }

    #[inline]
    fn resolve_with(self, object: MaybeRef<'a>, read: ReadObject<'a>) -> Option<Object<'a>> {
        match (object, self) {
            (MaybeRef::NotRef(object), _) => Some(object),
            (
                MaybeRef::Ref(obj_ref),
                Self::File {
                    xref,
                    object_stream_depth,
                    ..
                },
            ) => xref.load(obj_ref.into(), object_stream_depth, read),
            _ => None,
        }
    }
}
