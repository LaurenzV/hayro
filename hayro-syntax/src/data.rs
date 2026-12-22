use crate::object::{Object, ObjectIdentifier, Stream};
use crate::sync::FxHashMap;
use crate::sync::{Arc, Mutex, MutexExt};
use crate::util::SegmentList;
use crate::xref::{ObjectStream, XRef};
use alloc::vec::Vec;
use core::fmt::{Debug, Formatter};

/// A container for the bytes of a PDF file.
#[derive(Clone)]
pub struct PdfData {
    #[cfg(feature = "std")]
    inner: Arc<dyn AsRef<[u8]> + Send + Sync>,
    #[cfg(not(feature = "std"))]
    inner: Arc<dyn AsRef<[u8]>>,
}

impl Debug for PdfData {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "PdfData {{ ... }}")
    }
}

impl AsRef<[u8]> for PdfData {
    fn as_ref(&self) -> &[u8] {
        (*self.inner).as_ref()
    }
}

#[cfg(feature = "std")]
impl<T: AsRef<[u8]> + Send + Sync + 'static> From<Arc<T>> for PdfData {
    fn from(data: Arc<T>) -> Self {
        Self { inner: data }
    }
}

#[cfg(not(feature = "std"))]
impl<T: AsRef<[u8]> + 'static> From<Arc<T>> for PdfData {
    fn from(data: Arc<T>) -> Self {
        Self { inner: data }
    }
}

impl From<Vec<u8>> for PdfData {
    fn from(data: Vec<u8>) -> Self {
        Self {
            inner: Arc::new(data),
        }
    }
}

// Gives decoded object streams the same lifetime as the original data.
pub(crate) struct Data {
    data: PdfData,
    // 32 segments are more than enough as we can't have more objects than this.
    object_streams: SegmentList<Option<ObjectStream>, 32>,
    // Repairing the xref can change whether an object stream loads.
    map: Mutex<FxHashMap<(ObjectIdentifier, bool), usize>>,
}

impl Data {
    pub(crate) fn new(data: PdfData) -> Self {
        Self {
            data,
            object_streams: SegmentList::new(),
            map: Mutex::new(FxHashMap::default()),
        }
    }

    pub(crate) fn get(&self) -> &PdfData {
        &self.data
    }

    pub(crate) fn object_stream(
        &self,
        id: ObjectIdentifier,
        xref: &XRef,
        repaired: bool,
        depth: u8,
    ) -> Option<&ObjectStream> {
        let key = (id, repaired);

        if let Some(&idx) = self.map.get().get(&key) {
            return self.object_streams.get(idx)?.as_ref();
        }

        // Decoding may resolve other objects, so do it without holding the cache lock.
        let object_stream = xref
            .load(id, depth, Object::read_indirect)
            .and_then(Object::cast::<Stream<'_>>)
            .and_then(|stream| ObjectStream::new(&stream));

        let mut locked = self.map.get();

        if let Some(&idx) = locked.get(&key) {
            return self.object_streams.get(idx)?.as_ref();
        }

        let idx = locked.len();
        let object_stream = self.object_streams.get_or_init(idx, || object_stream);
        locked.insert(key, idx);

        object_stream.as_ref()
    }
}

impl Debug for Data {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Data {{ ... }}")
    }
}
