//! Streams.

use crate::crypto::DecryptionTarget;
use crate::filter::Filter;
use crate::object::Dict;
use crate::object::Name;
use crate::object::dict::keys::{DECODE_PARMS, F, FILTER, LENGTH, NAME, TYPE};
use crate::object::dict::names::{IDENTITY, XREF};
use crate::object::{Array, MaybeRef, Object, ObjectIdentifier, Origin, OwnedDict};
use crate::reader::Reader;
use crate::sync::Arc;
use crate::trivia::is_white_space_character;
use crate::util::find_needle;
use crate::xref::XRef;
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};
use core::hash::{Hash, Hasher};
use core::ops::Deref;

/// A stream of arbitrary data.
#[derive(Clone)]
pub struct Stream<'a>(Arc<Repr<'a>>);

impl<'a> Stream<'a> {
    /// Return the decrypted but undecoded data of the stream.
    pub fn raw_data(&self) -> Cow<'a, [u8]> {
        match &self.0.data {
            Data::Borrowed(data) => self.decrypt(data),
            Data::Owned(data) => Cow::Owned(data.to_vec()),
        }
    }

    /// Return the raw, underlying dictionary of the stream.
    pub fn dict(&self) -> &Dict<'a> {
        &self.0.dict
    }

    /// Return the object identifier of the stream, if it has one.
    // TODO: Reconsider this design. Streams in a file are always indirect objects, so this is only
    // optional because other data, like inline images, uses the same type.
    pub fn obj_id(&self) -> Option<ObjectIdentifier> {
        self.0.origin.id()
    }

    /// Return the filters that are applied to the stream.
    pub fn filters(&self) -> Vec<Filter> {
        self.filters_and_params().filters
    }

    /// Return the decoded data of the stream.
    pub fn decoded(&self) -> Result<Cow<'a, [u8]>, DecodeFailure> {
        self.decoded_image(&ImageDecodeParams::default())
            .map(|r| r.data)
    }

    /// Return the decoded data of a stream that doesn't use an image filter.
    pub fn decoded_data(&self) -> Result<Cow<'a, [u8]>, DecodeFailure> {
        if self.filters().iter().any(|filter| {
            matches!(
                filter,
                Filter::DctDecode
                    | Filter::JpxDecode
                    | Filter::Jbig2Decode
                    | Filter::CcittFaxDecode
            )
        }) {
            return Err(DecodeFailure::ImageDecode);
        }

        self.decoded()
    }

    /// Return the decoded data of the stream, with image metadata if available.
    pub fn decoded_image(
        &self,
        image_params: &ImageDecodeParams,
    ) -> Result<FilterResult<'a>, DecodeFailure> {
        if matches!(
            self.dict().get::<Object<'_>>(F),
            Some(Object::String(_) | Object::Dict(_))
        ) {
            return Err(DecodeFailure::StreamDecode);
        }

        let filters_and_params = self.filters_and_params();

        let mut current: Option<FilterResult<'a>> = None;

        for (i, (filter, params)) in filters_and_params
            .filters
            .iter()
            .zip(filters_and_params.params.iter())
            .enumerate()
        {
            if i == 0 && *filter == Filter::Crypt {
                continue;
            }

            let data = match current {
                Some(result) => result.data,
                None => self.data(),
            };

            current = Some(filter.apply(&data, params, image_params)?);
        }

        Ok(current.unwrap_or_else(|| FilterResult {
            data: self.raw_data(),
            image_data: None,
        }))
    }

    /// Return an owned copy of the stream.
    pub fn to_owned(&self) -> OwnedStream {
        OwnedStream {
            dict: self.dict().to_owned(),
            data: match &self.0.data {
                Data::Borrowed(data) => Arc::new(self.decrypt(data).into_owned()),
                Data::Owned(data) => data.clone(),
            },
        }
    }

    pub(crate) fn new(dict: Dict<'a>, data: &'a [u8]) -> Self {
        Self(Arc::new(Repr {
            dict,
            data: Data::Borrowed(data),
            origin: Origin::Detached,
        }))
    }

    pub(super) fn from_owned(stream: OwnedStream, origin: Origin<'a>) -> Self {
        Self(Arc::new(Repr {
            dict: Dict::from_owned(stream.dict, origin),
            data: Data::Owned(stream.data),
            origin,
        }))
    }

    pub(super) fn read(r: &mut Reader<'a>, dict: Dict<'a>, origin: Origin<'a>) -> Option<Self> {
        let data = read_length(&dict, origin)
            .and_then(|length| r.attempt(|r| read_data(r, length as usize)))
            .or_else(|| find_data(r))?;

        Some(Self(Arc::new(Repr {
            dict,
            data: Data::Borrowed(data),
            origin,
        })))
    }

    fn data(&self) -> Cow<'_, [u8]> {
        match &self.0.data {
            Data::Borrowed(data) => self.decrypt(data),
            Data::Owned(data) => Cow::Borrowed(data),
        }
    }

    fn decrypt<'b>(&self, data: &'b [u8]) -> Cow<'b, [u8]> {
        let Repr { dict, origin, .. } = &*self.0;

        if !origin.is_encrypted() || dict.get::<Name<'_>>(TYPE).as_deref() == Some(XREF) {
            return Cow::Borrowed(data);
        }

        let crypt_filter = self.crypt_filter();
        let target = match &crypt_filter {
            Some(name) => DecryptionTarget::Named(name),
            None => DecryptionTarget::Stream,
        };

        // TODO: MAybe an error would be better?
        origin.decrypt(data, target).unwrap_or_default()
    }

    fn crypt_filter(&self) -> Option<Name<'a>> {
        let FiltersAndParams { filters, params } = self.filters_and_params();

        (filters.first() == Some(&Filter::Crypt)).then(|| {
            params
                .first()
                .and_then(|params| params.get::<Name<'a>>(NAME))
                .unwrap_or(Name::new(IDENTITY))
        })
    }

    fn filters_and_params(&self) -> FiltersAndParams<'a> {
        let mut collected_filters = Vec::new();
        let mut collected_params = Vec::new();

        if let Some(filter) = self
            .dict()
            .get::<Name<'_>>(FILTER)
            .and_then(Filter::from_name)
        {
            let params = self
                .dict()
                .get::<Dict<'_>>(DECODE_PARMS)
                .unwrap_or_default();

            collected_filters.push(filter);
            collected_params.push(params);
        } else if let Some(filters) = self.dict().get::<Array<'_>>(FILTER) {
            let filters = filters.iter::<Name<'_>>().map(Filter::from_name);
            let mut params = self
                .dict()
                .get::<Array<'_>>(DECODE_PARMS)
                .map(|a| a.iter::<Object<'_>>());

            for filter in filters {
                let params = params
                    .as_mut()
                    .and_then(|p| p.next())
                    .and_then(|p| p.cast::<Dict<'_>>())
                    .unwrap_or_default();

                if let Some(filter) = filter {
                    collected_filters.push(filter);
                    collected_params.push(params);
                }
            }
        }

        FiltersAndParams {
            filters: collected_filters,
            params: collected_params,
        }
    }
}

impl PartialEq for Stream<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.dict() == other.dict() && *self.0.data == *other.0.data
    }
}

impl Hash for Stream<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let id = self.obj_id();
        id.hash(state);

        // An indirect object is already identified by its number.
        if id.is_none() {
            self.dict().hash(state);
            self.0.data.hash(state);
        }
    }
}

impl Debug for Stream<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Stream (len: {:?})", self.0.data.len())
    }
}

impl Display for Stream<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Stream (len: {})", self.0.data.len())
    }
}

/// An owned PDF stream.
#[derive(Clone, PartialEq, Hash)]
pub struct OwnedStream {
    dict: OwnedDict,
    data: Arc<Vec<u8>>,
}

impl OwnedStream {
    /// Create a stream from its dictionary and encoded data.
    pub fn new(dict: OwnedDict, data: impl Into<Vec<u8>>) -> Self {
        Self {
            dict,
            data: Arc::new(data.into()),
        }
    }

    /// Return a read-only view of the stream.
    pub fn view<'a>(&self, xref: &'a XRef) -> Stream<'a> {
        Stream::from_owned(self.clone(), Origin::file(xref))
    }

    /// Return the dictionary of the stream.
    pub fn dict(&self) -> &OwnedDict {
        &self.dict
    }

    /// Return the encoded data of the stream.
    pub fn raw_data(&self) -> &[u8] {
        &self.data
    }
}

impl Debug for OwnedStream {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Debug::fmt(&Stream::from_owned(self.clone(), Origin::Detached), f)
    }
}

impl Display for OwnedStream {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Display::fmt(&Stream::from_owned(self.clone(), Origin::Detached), f)
    }
}

/// Additional parameters for decoding images.
#[derive(Clone, PartialEq, Default)]
pub struct ImageDecodeParams {
    /// Whether the color space of the image is an indexed color space.
    pub is_indexed: bool,
    /// The components per channel of the image, if that information is available.
    pub num_components: Option<u8>,
    /// A hint for the desired image dimensions.
    pub target_dimension: Option<(u32, u32)>,
    /// The width of the image as indicated by the image dictionary.
    pub width: u32,
    /// The height of the image as indicated by the image dictionary.
    pub height: u32,
}

#[derive(Debug, Copy, Clone)]
/// A failure that can occur during decoding a data stream.
pub enum DecodeFailure {
    /// An image stream failed to decode.
    ImageDecode,
    /// A data stream failed to decode.
    StreamDecode,
}

/// The result of applying a filter.
pub struct FilterResult<'a> {
    /// The decoded data.
    pub data: Cow<'a, [u8]>,
    /// Additional data that is extracted from JPX image streams.
    pub image_data: Option<ImageData>,
}

impl FilterResult<'_> {
    pub(crate) fn from_data(data: Vec<u8>) -> Self {
        Self {
            data: Cow::Owned(data),
            image_data: None,
        }
    }
}

/// Additional data that is extracted from some image streams.
pub struct ImageData {
    /// An optional alpha channel of the image.
    pub alpha: Option<Vec<u8>>,
    /// The color space of the image.
    pub color_space: Option<ImageColorSpace>,
    /// The bits per component of the image.
    pub bits_per_component: u8,
    /// The width of the image.
    pub width: u32,
    /// The height of the image.
    pub height: u32,
}

/// An image color space.
#[derive(Debug, Copy, Clone)]
pub enum ImageColorSpace {
    /// Grayscale color space.
    Gray,
    /// RGB color space.
    Rgb,
    /// CMYK color space.
    Cmyk,
    /// An unknown color space.
    Unknown(u8),
}

pub(crate) fn skip_stream_start(r: &mut Reader<'_>) -> Option<()> {
    r.skip_white_spaces_and_comments();
    r.forward_tag(b"stream")?;
    r.forward_while(|b| matches!(b, b' ' | b'\t'));
    // A lone `\r` is technically not allowed, but no reason to not try it.
    r.read_eol()
}

struct Repr<'a> {
    dict: Dict<'a>,
    data: Data<'a>,
    origin: Origin<'a>,
}

enum Data<'a> {
    Borrowed(&'a [u8]),
    // Already decrypted.
    Owned(Arc<Vec<u8>>),
}

impl Deref for Data<'_> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(data) => data,
            Self::Owned(data) => data,
        }
    }
}

struct FiltersAndParams<'a> {
    filters: Vec<Filter>,
    params: Vec<Dict<'a>>,
}

fn read_length<'a>(dict: &Dict<'a>, origin: Origin<'a>) -> Option<u32> {
    // `Object::read` doesn't read streams, so a length that refers to its own stream can't recurse.
    let length = match dict.get_raw(LENGTH)? {
        MaybeRef::Ref(id) => origin.load(id, |r, origin| Object::read(r, origin))?,
        MaybeRef::NotRef(length) => length,
    };

    length.cast()
}

fn read_data<'a>(r: &mut Reader<'a>, length: usize) -> Option<&'a [u8]> {
    let data = r.read_bytes(length)?;
    r.skip_white_spaces();
    r.forward_tag(b"endstream")?;

    Some(data)
}

fn find_data<'a>(r: &mut Reader<'a>) -> Option<&'a [u8]> {
    // TODO: This search can take quadratic time in total when many streams with a wrong length
    // have no `endstream` after them, or only a distant one.
    let tail = r.tail()?;
    let end = find_needle(tail, b"endstream")?;
    r.skip_bytes(end + b"endstream".len())?;

    Some(&tail[..trim_trailing_ascii_whitespace(&tail[..end])])
}

fn trim_trailing_ascii_whitespace(data: &[u8]) -> usize {
    let mut end = data.len();

    while data
        .get(end.wrapping_sub(1))
        .copied()
        .is_some_and(is_white_space_character)
    {
        end -= 1;
    }

    end
}

#[cfg(test)]
mod tests {
    use crate::object::{Dict, FromBytes, Stream};
    use crate::reader::Reader;

    #[test]
    fn display() {
        let stream = Stream::from_bytes(b"<< /Length 3 >> stream\nabc\nendstream").unwrap();

        assert_eq!(format!("{stream}"), "Stream (len: 3)");
    }

    #[test]
    fn stream() {
        let data = b"<< /Length 10 >> stream\nabcdefghij\nendstream";
        let stream = Stream::from_bytes(data).unwrap();

        assert_eq!(stream.raw_data().as_ref(), b"abcdefghij");
    }

    #[test]
    fn stream_fallback() {
        let data = b"<< /Length 999 >> stream\nabcdefghij\nendstream";
        let stream = Stream::from_bytes(data).unwrap();

        assert_eq!(stream.raw_data().as_ref(), b"abcdefghij");
    }

    #[test]
    fn stream_with_external_file() {
        let data = b"<< /Length 3 /F (data.bin) >> stream\nabc\nendstream";
        let stream = Stream::from_bytes(data).unwrap();

        assert_eq!(stream.raw_data().as_ref(), b"abc");
        assert!(stream.dict().contains_key(crate::object::dict::keys::F));
        assert!(stream.decoded().is_err());
    }

    #[test]
    fn inline_filter_abbreviation() {
        let dict = Dict::read_inline(&mut Reader::new(b"/F /AHx ID")).unwrap();
        let stream = Stream::new(dict, b"41>");

        assert_eq!(stream.decoded().unwrap().as_ref(), b"A");
    }
}
