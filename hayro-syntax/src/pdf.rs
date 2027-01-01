use crate::PdfData;
use crate::object::Object;
use crate::page::{Page, PageList, root_node};
use crate::reader::Reader;
use crate::sync::OnceLock;
use crate::xref::XRef;

pub use crate::crypto::DecryptionError;
use crate::metadata::Metadata;

/// A PDF file.
pub struct Pdf {
    xref: XRef,
    header_version: PdfVersion,
    pages: OnceLock<PageList>,
    data: PdfData,
}

impl Pdf {
    /// Try to read the given PDF file.
    pub fn new(data: impl Into<PdfData>) -> Result<Self, LoadPdfError> {
        Self::new_with_password(data, "")
    }

    /// Try to read the given PDF file with a password.
    pub fn new_with_password(
        data: impl Into<PdfData>,
        password: &str,
    ) -> Result<Self, LoadPdfError> {
        let data = data.into();
        let password = password.as_bytes();
        let version = find_version(data.as_ref()).unwrap_or(PdfVersion::Pdf10);
        let xref = XRef::new(&data, password)?;
        let pages = OnceLock::new();

        if root_node(&xref).is_none() {
            let list = PageList::new_brute_force(&xref).ok_or(LoadPdfError::Invalid)?;
            let _ = pages.set(list);
        }

        Ok(Self {
            xref,
            header_version: version,
            pages,
            data,
        })
    }

    /// Return an iterator over all objects defined in the PDF file.
    pub fn objects(&self) -> impl IntoIterator<Item = Object<'_>> {
        self.xref.objects().map(|(_, object)| object)
    }

    /// Return the version of the PDF file.
    pub fn version(&self) -> PdfVersion {
        self.xref.version().unwrap_or(self.header_version)
    }

    /// Return the underlying data of the PDF file.
    pub fn data(&self) -> &PdfData {
        &self.data
    }

    /// Return an iterator over the pages of the PDF file.
    pub fn pages(&self) -> impl DoubleEndedIterator<Item = Page<'_>> + ExactSizeIterator {
        self.page_list().iter(&self.xref)
    }

    /// Return the page with the given index.
    pub fn page(&self, index: usize) -> Option<Page<'_>> {
        self.page_list().get(index, &self.xref)
    }

    /// Return the xref of the PDF file.
    pub fn xref(&self) -> &XRef {
        &self.xref
    }

    /// Return the metadata in the document information dictionary of the document.
    pub fn metadata(&self) -> Metadata {
        self.xref.metadata()
    }

    fn page_list(&self) -> &PageList {
        self.pages.get_or_init(|| {
            PageList::new(&self.xref)
                .or_else(|| PageList::new_brute_force(&self.xref))
                .unwrap_or_default()
        })
    }
}

/// An error that occurred while loading a PDF file.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum LoadPdfError {
    /// An error occurred while processing an encrypted document.
    Decryption(DecryptionError),
    /// The PDF was invalid or could not be parsed due to some other unknown reason.
    Invalid,
}

impl core::fmt::Display for LoadPdfError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Decryption(_) => write!(f, "failed to decrypt PDF"),
            Self::Invalid => write!(f, "invalid PDF"),
        }
    }
}

impl core::error::Error for LoadPdfError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Decryption(e) => Some(e),
            Self::Invalid => None,
        }
    }
}

impl From<DecryptionError> for LoadPdfError {
    fn from(error: DecryptionError) -> Self {
        Self::Decryption(error)
    }
}

/// The version of a PDF document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PdfVersion {
    /// PDF 1.0.
    Pdf10,
    /// PDF 1.1.
    Pdf11,
    /// PDF 1.2.
    Pdf12,
    /// PDF 1.3.
    Pdf13,
    /// PDF 1.4.
    Pdf14,
    /// PDF 1.5.
    Pdf15,
    /// PDF 1.6.
    Pdf16,
    /// PDF 1.7.
    Pdf17,
    /// PDF 2.0.
    Pdf20,
}

impl PdfVersion {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes.get(..3)? {
            b"1.0" => Some(Self::Pdf10),
            b"1.1" => Some(Self::Pdf11),
            b"1.2" => Some(Self::Pdf12),
            b"1.3" => Some(Self::Pdf13),
            b"1.4" => Some(Self::Pdf14),
            b"1.5" => Some(Self::Pdf15),
            b"1.6" => Some(Self::Pdf16),
            b"1.7" => Some(Self::Pdf17),
            b"2.0" => Some(Self::Pdf20),
            _ => None,
        }
    }
}

fn find_version(data: &[u8]) -> Option<PdfVersion> {
    let data = &data[..data.len().min(2000)];
    let mut r = Reader::new(data);

    while r.forward_tag(b"%PDF-").is_none() {
        r.read_byte()?;
    }

    PdfVersion::from_bytes(r.tail()?)
}
