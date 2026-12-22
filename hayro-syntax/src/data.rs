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
    #[cfg(feature = "images")]
    jbig2_globals: Mutex<Option<CachedJbig2Globals>>,
}

impl Data {
    pub(crate) fn new(data: PdfData) -> Self {
        Self {
            data,
            object_streams: SegmentList::new(),
            map: Mutex::new(FxHashMap::default()),
            #[cfg(feature = "images")]
            jbig2_globals: Mutex::new(None),
        }
    }

    pub(crate) fn get(&self) -> &PdfData {
        &self.data
    }

    #[cfg(feature = "images")]
    pub(crate) fn jbig2_globals(
        &self,
        id: ObjectIdentifier,
        xref: &XRef,
        depth: u8,
        settings: &hayro_jbig2::DecodeSettings,
    ) -> hayro_jbig2::Result<Option<Arc<hayro_jbig2::Globals>>> {
        let repaired = xref.is_repaired();
        let matches = |cached: &CachedJbig2Globals| cached.id == id && cached.repaired == repaired;
        if let Some(cached) = self.jbig2_globals.get().as_ref().filter(|c| matches(c)) {
            return Ok(Some(cached.globals.clone()));
        }

        let Some(bytes) = xref
            .load(id, depth, Object::read_indirect)
            .and_then(Object::cast::<Stream<'_>>)
            .and_then(|g| g.decoded_data().ok())
        else {
            return Ok(None);
        };
        let globals = Arc::new(hayro_jbig2::Globals::new(&bytes, settings)?);
        if xref.is_repaired() != repaired {
            return Ok(Some(globals));
        }

        let mut slot = self.jbig2_globals.get();
        if let Some(cached) = &*slot {
            if matches(cached) {
                return Ok(Some(cached.globals.clone()));
            }
            if cached.repaired && !repaired {
                return Ok(Some(globals));
            }
        }
        let evicted = slot.replace(CachedJbig2Globals {
            id,
            repaired,
            globals: globals.clone(),
        });
        drop(slot);
        drop(evicted);
        Ok(Some(globals))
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

#[cfg(feature = "images")]
struct CachedJbig2Globals {
    id: ObjectIdentifier,
    repaired: bool,
    globals: Arc<hayro_jbig2::Globals>,
}

#[cfg(all(test, feature = "images"))]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn jbig2_globals_with_shared_decode_parms() {
        let bytes =
            miniz_oxide::deflate::compress_to_vec_zlib(&[0, 0, 0, 0, 1, 51, 0, 0, 0, 0, 0, 0], 1);
        let page = "\0\0\0\x02\x30\0\x01\0\0\0\x13\0\0\0\x01\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0";
        let mut pdf = format!(
            "%PDF-1.5\n\
             1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [] /Count 0 >> endobj\n\
             3 0 obj << /Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 6 0 R >> /Length 30 >> stream\n{page}\nendstream endobj\n\
             4 0 obj << /Filter /JBIG2Decode /DecodeParms 5 0 R /Length 30 >> stream\n{page}\nendstream endobj\n\
             5 0 obj << /JBIG2Globals 6 0 R /Predictor 12 /Columns 11 >> endobj\n\
             6 0 obj << /Filter /FlateDecode /DecodeParms 5 0 R /Length {} >> stream\n",
            bytes.len()
        ).into_bytes();
        pdf.extend(bytes);
        pdf.extend(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF");
        for order in [[3, 4], [4, 3]] {
            let pdf = crate::Pdf::new(pdf.clone()).unwrap();
            let xref = pdf.xref();
            let [first, second] = order.map(|n| {
                let image = xref.get::<Stream<'_>>(ObjectIdentifier::new(n, 0)).unwrap();
                assert_eq!(image.decoded().unwrap().as_ref(), &[255]);
                let slot = xref.data().jbig2_globals.get();
                let cached = slot.as_ref().unwrap();
                assert_eq!(cached.id, ObjectIdentifier::new(6, 0));
                cached.globals.clone()
            });
            assert!(Arc::ptr_eq(&first, &second));
        }
    }
}
