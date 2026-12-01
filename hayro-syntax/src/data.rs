use crate::object::ObjectIdentifier;
use crate::object::Stream;
use crate::reader::ReaderContext;
use crate::sync::FxHashMap;
use crate::sync::{Arc, Mutex, MutexExt};
use crate::util::SegmentList;
use crate::xref::ObjectStream;
use alloc::vec::Vec;
#[cfg(feature = "images")]
use alloc::{borrow::Cow, boxed::Box};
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
    object_streams: SegmentList<ObjectStream, 32>,
    #[cfg(feature = "images")]
    jbig2_globals: Mutex<GlobalsCache>,
    map: Mutex<FxHashMap<ObjectIdentifier, usize>>,
}

impl Debug for Data {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Data {{ ... }}")
    }
}

impl Data {
    pub(crate) fn new(data: PdfData) -> Self {
        Self {
            data,
            object_streams: SegmentList::new(),
            #[cfg(feature = "images")]
            jbig2_globals: Mutex::new(GlobalsCache {
                entries: Vec::new(),
                total_bytes: 0,
            }),
            map: Mutex::new(FxHashMap::default()),
        }
    }

    pub(crate) fn get(&self) -> &PdfData {
        &self.data
    }

    #[cfg(feature = "images")]
    pub(crate) fn jbig2_globals(&self, bytes: Cow<'_, [u8]>) -> Option<Arc<hayro_jbig2::Globals>> {
        let offset = match &bytes {
            Cow::Borrowed([]) => Some(0),
            Cow::Borrowed(slice) => {
                let document = self.data.as_ref();
                (slice.as_ptr() as usize)
                    .checked_sub(document.as_ptr() as usize)
                    .filter(|&start| {
                        document
                            .get(start..)
                            .is_some_and(|tail| tail.len() >= slice.len())
                    })
            }
            Cow::Owned(_) => None,
        };
        if let Some(hit) = self.jbig2_globals.get().get(offset, &bytes) {
            return Some(hit);
        }

        let globals = Arc::new(
            hayro_jbig2::Globals::new(&bytes, &hayro_jbig2::DecodeSettings::default()).ok()?,
        );
        let key_bytes = if offset.is_some() { 0 } else { bytes.len() };
        let entry_bytes = globals.retained_bytes().saturating_add(key_bytes);
        if entry_bytes > MAX_CACHED_GLOBALS_BYTES {
            return Some(globals);
        }

        let mut cache = self.jbig2_globals.get();
        if let Some(hit) = cache.get(offset, &bytes) {
            return Some(hit);
        }
        while cache.entries.len() >= MAX_CACHED_GLOBALS
            || cache.total_bytes > MAX_CACHED_GLOBALS_BYTES - entry_bytes
        {
            let oldest = cache.entries.remove(0);
            cache.total_bytes -= oldest.bytes;
        }
        let key = match offset {
            Some(offset) => GlobalsKey::Range {
                offset,
                len: bytes.len(),
            },
            None => GlobalsKey::Owned(bytes.into_owned().into_boxed_slice()),
        };
        cache.entries.push(GlobalsEntry {
            key,
            globals: globals.clone(),
            bytes: entry_bytes,
        });
        cache.total_bytes += entry_bytes;
        Some(globals)
    }

    pub(crate) fn object_stream(
        &self,
        id: ObjectIdentifier,
        ctx: &ReaderContext<'_>,
    ) -> Option<&ObjectStream> {
        if let Some(&idx) = self.map.get().get(&id) {
            return self.object_streams.get(idx);
        }

        // Decoding may resolve other objects, so do it without holding the cache lock.
        let stream = ctx.xref().get_with::<Stream<'_>>(id, ctx)?;
        let object_stream = ObjectStream::new(&stream)?;

        let mut locked = self.map.get();
        if let Some(&idx) = locked.get(&id) {
            return self.object_streams.get(idx);
        }

        let idx = locked.len();
        let object_stream = self.object_streams.get_or_init(idx, || object_stream);
        locked.insert(id, idx);

        Some(object_stream)
    }
}

#[cfg(feature = "images")]
const MAX_CACHED_GLOBALS: usize = 4;

#[cfg(feature = "images")]
const MAX_CACHED_GLOBALS_BYTES: usize = 32 * 1024 * 1024;

#[cfg(feature = "images")]
enum GlobalsKey {
    Range { offset: usize, len: usize },
    Owned(Box<[u8]>),
}

#[cfg(feature = "images")]
struct GlobalsEntry {
    key: GlobalsKey,
    globals: Arc<hayro_jbig2::Globals>,
    bytes: usize,
}

#[cfg(feature = "images")]
struct GlobalsCache {
    entries: Vec<GlobalsEntry>,
    total_bytes: usize,
}

#[cfg(feature = "images")]
impl GlobalsCache {
    fn get(&mut self, offset: Option<usize>, bytes: &[u8]) -> Option<Arc<hayro_jbig2::Globals>> {
        let index = self.entries.iter().position(|entry| match &entry.key {
            GlobalsKey::Range { offset: start, len } => {
                offset == Some(*start) && *len == bytes.len()
            }
            GlobalsKey::Owned(key) => offset.is_none() && key.as_ref() == bytes,
        })?;
        self.entries[index..].rotate_left(1);
        Some(self.entries.last()?.globals.clone())
    }
}

#[cfg(all(test, feature = "images"))]
mod tests {
    use super::*;

    fn pdf() -> crate::Pdf {
        crate::Pdf::new(std::fs::read("../tests/pdfs/other/shared_jbig2_globals.pdf").unwrap())
            .unwrap()
    }

    fn stream(pdf: &crate::Pdf, id: u32) -> Stream<'_> {
        pdf.xref().get(ObjectIdentifier::new(id, 0)).unwrap()
    }

    #[test]
    fn shared_jbig2_globals() {
        let pdf = pdf();
        let check = |id, pixel| assert_eq!(stream(&pdf, id).decoded().unwrap().as_ref(), [pixel]);
        let cache = &pdf.xref().data().unwrap().jbig2_globals;
        check(8, 255);
        let first = {
            let cache = cache.get();
            let [first] = cache.entries.as_slice() else {
                panic!("expected one globals entry")
            };
            assert!(matches!(first.key, GlobalsKey::Range { .. }));
            Arc::downgrade(&first.globals)
        };
        check(9, 0);
        assert!(first.upgrade().is_some());
        let second = {
            let cache = cache.get();
            let [first, second] = cache.entries.as_slice() else {
                panic!("expected two globals")
            };
            assert!(matches!(first.key, GlobalsKey::Range { .. }));
            assert!(matches!(second.key, GlobalsKey::Owned(_)));
            Arc::downgrade(&second.globals)
        };
        check(13, 255);
        check(9, 0);
        assert!(first.upgrade().is_some());
        assert!(second.upgrade().is_some());
        for id in [10, 11, 13, 12] {
            check(id, 255);
        }
        assert!(first.upgrade().is_some());
        assert!(second.upgrade().is_none());
        assert_eq!(cache.get().entries.len(), MAX_CACHED_GLOBALS);
        check(9, 0);
    }

    #[test]
    fn globals_byte_budget() {
        let pdf = pdf();
        let data = pdf.xref().data().unwrap();
        let white = stream(&pdf, 3).raw_data();
        let padded = |dictionary: &[u8], len| {
            const END_OF_FILE: [u8; 11] = [0, 0, 0, 1, 51, 0, 0, 0, 0, 0, 0];
            let mut bytes = vec![0; len];
            bytes[..dictionary.len()].copy_from_slice(dictionary);
            bytes[dictionary.len()..][..END_OF_FILE.len()].copy_from_slice(&END_OF_FILE);
            Cow::Owned(bytes)
        };
        let first_len = MAX_CACHED_GLOBALS_BYTES / 2 + 1;
        let second_len = first_len + 1;
        let first = {
            let first = data.jbig2_globals(padded(&white, first_len)).unwrap();
            let cache = data.jbig2_globals.get();
            assert_eq!(cache.entries.len(), 1);
            assert_eq!(cache.total_bytes, first_len + first.retained_bytes());
            assert!(cache.total_bytes > MAX_CACHED_GLOBALS_BYTES / 2);
            Arc::downgrade(&first)
        };
        let second = data.jbig2_globals(padded(&white, second_len)).unwrap();
        assert!(first.upgrade().is_none());
        {
            let cache = data.jbig2_globals.get();
            assert_eq!(cache.entries.len(), 1);
            assert!(Arc::ptr_eq(&cache.entries[0].globals, &second));
            assert_eq!(cache.total_bytes, second_len + second.retained_bytes());
        }
        let black = stream(&pdf, 4).decoded().unwrap();
        let oversized = data
            .jbig2_globals(padded(&black, MAX_CACHED_GLOBALS_BYTES + 1))
            .unwrap();
        let page_data = stream(&pdf, 9).raw_data();
        let settings = hayro_jbig2::DecodeSettings::default();
        let page =
            hayro_jbig2::Page::new_embedded(&page_data, Some(&oversized), &settings).unwrap();
        assert_eq!(page.decode().unwrap().data_u8().unwrap(), [0]);
        {
            let cache = data.jbig2_globals.get();
            assert_eq!(cache.entries.len(), 1);
            assert!(Arc::ptr_eq(&cache.entries[0].globals, &second));
        }
        assert!(Arc::ptr_eq(
            &second,
            &data.jbig2_globals(padded(&white, second_len)).unwrap()
        ));
    }

    #[test]
    fn globals_with_cyclic_decode_params() {
        for order in [[16, 17], [17, 16]] {
            let pdf = pdf();
            for id in order {
                let pixels = stream(&pdf, id).decoded().unwrap();
                assert_eq!(pixels.as_ref(), [if id == 16 { 0 } else { 255 }]);
            }
        }
    }
}
