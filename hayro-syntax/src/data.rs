use crate::object::{Object, ObjectIdentifier, Stream};
use crate::sync::FxHashMap;
use crate::sync::{Arc, Mutex, MutexExt, OnceLock};
use crate::util::SegmentList;
use crate::xref::{ObjectStream, XRef};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::{Debug, Formatter};

/// Random access to the bytes of a PDF file.
///
/// Objects that could not be read are treated as missing, so a caller whose stream can fail should
/// remember the failure and discard the [`Pdf`](crate::Pdf).
pub trait ByteStream: MaybeSendSync {
    /// The length of the file in bytes.
    fn len(&self) -> usize;

    /// Whether the file is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Fill `buf` with the bytes starting at `offset`, returning whether that succeeded.
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> bool;
}

/// `Send + Sync` with the `std` feature, and nothing without it.
#[cfg(feature = "std")]
pub trait MaybeSendSync: Send + Sync {}
#[cfg(feature = "std")]
impl<T: Send + Sync> MaybeSendSync for T {}

/// `Send + Sync` with the `std` feature, and nothing without it.
#[cfg(not(feature = "std"))]
pub trait MaybeSendSync {}
#[cfg(not(feature = "std"))]
impl<T> MaybeSendSync for T {}

/// A container for the bytes of a PDF file.
#[derive(Clone)]
pub struct PdfData(Inner);

#[derive(Clone)]
enum Inner {
    #[cfg(feature = "std")]
    Slice(Arc<dyn AsRef<[u8]> + Send + Sync>),
    #[cfg(not(feature = "std"))]
    Slice(Arc<dyn AsRef<[u8]>>),
    Stream(Arc<Streamed>),
}

struct Streamed {
    stream: Box<dyn ByteStream>,
    // Append-only, so that objects can borrow from the ranges.
    ranges: SegmentList<Box<[u8]>, 32>,
    index: Mutex<RangeIndex>,
    all: OnceLock<Box<[u8]>>,
}

#[derive(Default)]
struct RangeIndex {
    map: FxHashMap<(usize, usize), usize>,
    bytes: usize,
}

impl Streamed {
    fn read(&self, offset: usize, end: usize) -> Option<Box<[u8]>> {
        let mut buf = vec![0; end - offset].into_boxed_slice();

        self.stream.read_at(offset, &mut buf).then_some(buf)
    }

    fn all(&self) -> &[u8] {
        self.all
            .get_or_init(|| self.read(0, self.stream.len()).unwrap_or_default())
    }

    fn range(&self, offset: usize, end: usize) -> Option<&[u8]> {
        if let Some(all) = self.all.get() {
            return all.get(offset..end);
        }

        let bytes = {
            let index = self.index.get();
            if let Some(&idx) = index.map.get(&(offset, end)) {
                return self.ranges.get(idx).map(|r| &**r);
            }
            index.bytes
        };

        // Overlapping ranges could otherwise add up to many times the file.
        if bytes + (end - offset) > self.stream.len().saturating_mul(2) {
            return self.all().get(offset..end);
        }

        // Reading can take long, so do it without holding the lock.
        let range = self.read(offset, end)?;

        let mut index = self.index.get();
        let next = index.map.len();
        let idx = *index.map.entry((offset, end)).or_insert(next);
        if idx == next {
            index.bytes += end - offset;
        }

        Some(self.ranges.get_or_init(idx, || range))
    }
}

impl PdfData {
    /// Read the file from a stream, as its parts are needed.
    ///
    /// Damage is only repaired when met, so a damaged file can read differently than from memory.
    pub fn from_stream(stream: impl ByteStream + 'static) -> Self {
        Self(Inner::Stream(Arc::new(Streamed {
            stream: Box::new(stream),
            ranges: SegmentList::new(),
            index: Mutex::new(RangeIndex::default()),
            all: OnceLock::new(),
        })))
    }

    /// Whether the file is a stream that was not read whole yet.
    pub(crate) fn is_partial(&self) -> bool {
        matches!(&self.0, Inner::Stream(s) if s.all.get().is_none())
    }

    pub(crate) fn len(&self) -> usize {
        match &self.0 {
            Inner::Slice(s) => (**s).as_ref().len(),
            Inner::Stream(s) => s.stream.len(),
        }
    }

    /// The bytes in the range, clamped to the file. `None` if the stream failed.
    pub(crate) fn range(&self, offset: usize, end: usize) -> Option<&[u8]> {
        let end = end.min(self.len());
        if offset >= end {
            return Some(&[]);
        }

        match &self.0 {
            Inner::Slice(s) => (**s).as_ref().get(offset..end),
            Inner::Stream(s) => s.range(offset, end),
        }
    }
}

impl Debug for PdfData {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "PdfData {{ ... }}")
    }
}

/// Reads the whole file if it is a stream.
impl AsRef<[u8]> for PdfData {
    fn as_ref(&self) -> &[u8] {
        match &self.0 {
            Inner::Slice(s) => (**s).as_ref(),
            Inner::Stream(s) => s.all(),
        }
    }
}

#[cfg(feature = "std")]
impl<T: AsRef<[u8]> + Send + Sync + 'static> From<Arc<T>> for PdfData {
    fn from(data: Arc<T>) -> Self {
        Self(Inner::Slice(data))
    }
}

#[cfg(not(feature = "std"))]
impl<T: AsRef<[u8]> + 'static> From<Arc<T>> for PdfData {
    fn from(data: Arc<T>) -> Self {
        Self(Inner::Slice(data))
    }
}

impl From<Vec<u8>> for PdfData {
    fn from(data: Vec<u8>) -> Self {
        Self(Inner::Slice(Arc::new(data)))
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
