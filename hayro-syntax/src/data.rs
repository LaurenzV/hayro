use crate::object::ObjectIdentifier;
use crate::object::Stream;
use crate::reader::ReaderContext;
use crate::sync::FxHashMap;
use crate::sync::{Arc, Mutex, MutexExt};
use crate::util::SegmentList;
use crate::xref::ObjectStream;
#[cfg(feature = "images")]
use alloc::borrow::Cow;
#[cfg(feature = "images")]
use alloc::boxed::Box;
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
    object_streams: SegmentList<ObjectStream, 32>,
    #[cfg(feature = "images")]
    jbig2_globals: Mutex<Option<CachedGlobals>>,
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
            jbig2_globals: Mutex::new(None),
            map: Mutex::new(FxHashMap::default()),
        }
    }

    pub(crate) fn get(&self) -> &PdfData {
        &self.data
    }

    #[cfg(feature = "images")]
    pub(crate) fn jbig2_globals(&self, bytes: Cow<'_, [u8]>) -> Option<Arc<hayro_jbig2::Globals>> {
        use hayro_jbig2::{DecodeError, DecodeSettings, Globals};

        if bytes.len() <= MAX_CACHED_GLOBALS_KEY_BYTES {
            let mut slot = self.jbig2_globals.get();
            if let Some(cached) = &*slot
                && cached.key.as_ref() == bytes.as_ref()
            {
                return Some(cached.globals.clone());
            }

            *slot = None;
            let settings = DecodeSettings {
                memory_limit: Some(MAX_CACHED_GLOBALS_DECODED_BYTES),
                ..DecodeSettings::default()
            };
            match Globals::new(&bytes, &settings) {
                Ok(globals) => {
                    let globals = Arc::new(globals);
                    *slot = Some(CachedGlobals {
                        key: bytes.into(),
                        globals: globals.clone(),
                    });
                    return Some(globals);
                }
                Err(DecodeError::MemoryLimitExceeded) => {}
                Err(_) => return None,
            }
        }

        Globals::new(&bytes, &DecodeSettings::default())
            .ok()
            .map(Arc::new)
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
struct CachedGlobals {
    key: Box<[u8]>,
    globals: Arc<hayro_jbig2::Globals>,
}

#[cfg(feature = "images")]
const MAX_CACHED_GLOBALS_KEY_BYTES: usize = 4 * 1024 * 1024;

#[cfg(feature = "images")]
const MAX_CACHED_GLOBALS_DECODED_BYTES: usize = 16 * 1024 * 1024;

#[cfg(all(test, feature = "images"))]
mod tests {
    use super::*;

    fn striped_pattern_dictionary(patterns: u32) -> Vec<u8> {
        const HEIGHT: u8 = 128;
        // A T.6 horizontal run of 63 white and 65 black pixels.
        const STRIPE: [u8; 3] = [0x26, 0x80, 0x7a];
        let rows = patterns * u32::from(HEIGHT);
        let mut bytes = vec![0, 0, 0, 1, 16, 0, 0];
        bytes.extend((7 + rows * STRIPE.len() as u32).to_be_bytes());
        bytes.extend([1, 128, HEIGHT]);
        bytes.extend((patterns - 1).to_be_bytes());
        for _ in 0..rows {
            bytes.extend(STRIPE);
        }
        bytes
    }

    #[test]
    fn reuses_only_matching_jbig2_globals() {
        let data = Data::new(Vec::new().into());
        let globals = |bytes: &[u8]| data.jbig2_globals(Cow::Borrowed(bytes)).unwrap();
        let first = globals(&[]);
        assert!(Arc::ptr_eq(&first, &globals(&[])));

        let mut bytes = b"\0\0\0\x01\x33\0\0\0\0\0\0".to_vec();
        bytes.resize(MAX_CACHED_GLOBALS_KEY_BYTES + 1, 0);
        let at_limit = &bytes[..MAX_CACHED_GLOBALS_KEY_BYTES];
        let second = globals(at_limit);
        assert!(!Arc::ptr_eq(&first, &second));

        let oversized = globals(&bytes);
        assert_eq!(Arc::strong_count(&oversized), 1);
        assert!(Arc::ptr_eq(&second, &globals(at_limit)));
        assert!(!Arc::ptr_eq(&first, &globals(&[])));

        let dictionary = striped_pattern_dictionary(1);
        let small = globals(&dictionary);
        assert!(Arc::ptr_eq(&small, &globals(&dictionary)));

        let large_dictionary = striped_pattern_dictionary(8193);
        assert!(large_dictionary.len() <= MAX_CACHED_GLOBALS_KEY_BYTES);
        assert_eq!(Arc::strong_count(&globals(&large_dictionary)), 1);
        assert!(data.jbig2_globals.get().is_none());
    }
}
