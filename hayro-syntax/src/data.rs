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
            jbig2_globals: Mutex::new(GlobalsCache::with_limits(
                MAX_CACHED_GLOBALS,
                MAX_CACHED_GLOBALS_BYTES,
            )),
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
        let max_bytes = {
            let mut cache = self.jbig2_globals.get();
            if let Some(hit) = cache.get(offset, &bytes) {
                return Some(hit);
            }
            cache.max_bytes
        };

        let globals = Arc::new(
            hayro_jbig2::Globals::new(&bytes, &hayro_jbig2::DecodeSettings::default()).ok()?,
        );
        let key_bytes = if offset.is_some() { 0 } else { bytes.len() };
        let entry_bytes = globals.retained_bytes().saturating_add(key_bytes);
        if entry_bytes > max_bytes {
            return Some(globals);
        }

        let mut cache = self.jbig2_globals.get();
        if let Some(hit) = cache.get(offset, &bytes) {
            return Some(hit);
        }
        while cache.entries.len() >= cache.max_entries
            || cache.total_bytes > max_bytes - entry_bytes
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
    max_entries: usize,
    max_bytes: usize,
}

#[cfg(feature = "images")]
impl GlobalsCache {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        assert!(max_entries > 0);
        Self {
            entries: Vec::new(),
            total_bytes: 0,
            max_entries,
            max_bytes,
        }
    }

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
    use alloc::format;
    use alloc::vec;

    const WHITE_PATTERN: &[u8] = &[
        0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 11, 1, 1, 1, 0, 0, 0, 0, 128, 8, 0, 128,
    ];
    const BLACK_PATTERN: &[u8] = &[
        0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 11, 1, 1, 1, 0, 0, 0, 0, 80, 1, 0, 16,
    ];
    const PAGE: &[u8] = &[
        0, 0, 0, 1, 48, 0, 1, 0, 0, 0, 19, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
        0, 0, 0, 2, 22, 32, 0, 1, 0, 0, 0, 38, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 3, 49, 0, 1, 0, 0,
        0, 0,
    ];
    const HEADER: &[u8] = b"%PDF-1.5\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [] /Count 0 >> endobj\n";

    fn stream(bytes: &mut Vec<u8>, id: u32, contents: &[u8], params: &str) {
        bytes.extend(
            format!(
                "{id} 0 obj << /Length {} {params} >>\nstream\n",
                contents.len()
            )
            .bytes(),
        );
        bytes.extend(contents);
        bytes.extend(b"\nendstream\nendobj\n");
    }

    fn decode(pdf: &crate::Pdf, id: u32) -> Option<Vec<u8>> {
        pdf.xref()
            .get::<Stream<'_>>(ObjectIdentifier::new(id, 0))?
            .decoded()
            .ok()
            .map(Cow::into_owned)
    }

    #[test]
    fn shared_jbig2_globals() {
        let mut bytes = HEADER.to_vec();
        for id in 3..=7 {
            if id == 4 {
                stream(
                    &mut bytes,
                    id,
                    &miniz_oxide::deflate::compress_to_vec_zlib(BLACK_PATTERN, 6),
                    "/Filter /FlateDecode",
                );
            } else {
                stream(&mut bytes, id, WHITE_PATTERN, "");
            }
            stream(
                &mut bytes,
                id + 5,
                PAGE,
                &format!("/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals {id} 0 R >>"),
            );
        }
        stream(
            &mut bytes,
            13,
            PAGE,
            "/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 3 0 R >>",
        );

        let pdf = crate::Pdf::new(bytes).unwrap();
        let decode = |id| decode(&pdf, id).unwrap();
        let cache = &pdf.xref().data().unwrap().jbig2_globals;
        let a = decode(8);
        let first = Arc::downgrade(&cache.get().entries[0].globals);
        let b = decode(9);
        let second = Arc::downgrade(&cache.get().entries[1].globals);
        assert_eq!(a, [255]);
        assert!(matches!(
            cache.get().entries[0].key,
            GlobalsKey::Range { .. }
        ));
        assert_eq!(b, [0]);
        assert!(matches!(cache.get().entries[1].key, GlobalsKey::Owned(_)));
        assert_eq!(decode(13), a);
        assert_eq!(decode(9), b);
        assert!(first.upgrade().is_some());
        assert!(second.upgrade().is_some());
        for id in 10..=11 {
            assert_eq!(decode(id), a);
        }
        assert_eq!(decode(13), a);
        assert_eq!(decode(12), a);
        assert!(first.upgrade().is_some());
        assert!(second.upgrade().is_none());
        assert_eq!(cache.get().entries.len(), MAX_CACHED_GLOBALS);
        assert_eq!(decode(9), b);
    }

    #[test]
    fn globals_byte_budget() {
        let data = Data::new(WHITE_PATTERN.to_vec().into());
        let size =
            hayro_jbig2::Globals::new(WHITE_PATTERN, &hayro_jbig2::DecodeSettings::default())
                .unwrap()
                .retained_bytes();
        *data.jbig2_globals.get() = GlobalsCache::with_limits(4, size + WHITE_PATTERN.len());
        let first = data
            .jbig2_globals(Cow::Borrowed(data.get().as_ref()))
            .unwrap();
        let second = data.jbig2_globals(Cow::Borrowed(BLACK_PATTERN)).unwrap();
        {
            let cache = data.jbig2_globals.get();
            assert_eq!(cache.entries.len(), 1);
            assert!(Arc::ptr_eq(&cache.entries[0].globals, &second));
            assert_eq!(cache.total_bytes, size + BLACK_PATTERN.len());
        }
        let large = [WHITE_PATTERN, WHITE_PATTERN].concat();
        let uncached = data.jbig2_globals(Cow::Owned(large)).unwrap();
        let pixel = |globals: &hayro_jbig2::Globals| {
            hayro_jbig2::Page::new_embedded(
                PAGE,
                Some(globals),
                &hayro_jbig2::DecodeSettings::default(),
            )
            .unwrap()
            .decode()
            .unwrap()
            .data_u8()
            .unwrap()
        };
        assert_eq!(pixel(&uncached), pixel(&first));
        assert!(Arc::ptr_eq(
            &second,
            &data
                .jbig2_globals(Cow::Owned(BLACK_PATTERN.to_vec()))
                .unwrap()
        ));
        assert_eq!(data.jbig2_globals.get().entries.len(), 1);
    }

    #[test]
    fn globals_with_cyclic_decode_params() {
        let mut bytes = HEADER.to_vec();
        bytes.extend(b"3 0 obj << /JBIG2Globals 4 0 R /Predictor 2 /Columns 22 >> endobj\n");
        stream(
            &mut bytes,
            4,
            &miniz_oxide::deflate::compress_to_vec_zlib(BLACK_PATTERN, 6),
            "/Filter /FlateDecode /DecodeParms 3 0 R",
        );
        stream(
            &mut bytes,
            5,
            PAGE,
            "/Filter /JBIG2Decode /DecodeParms 3 0 R",
        );
        stream(
            &mut bytes,
            6,
            PAGE,
            "/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 4 0 R >>",
        );
        for order in [[5, 6], [6, 5]] {
            let pdf = crate::Pdf::new(bytes.clone()).unwrap();
            for id in order {
                assert_eq!(decode(&pdf, id), Some(vec![if id == 5 { 0 } else { 255 }]));
            }
        }
    }
}
