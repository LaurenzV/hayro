use crate::PdfData;
use crate::object::Object;
use crate::page::Pages;
use crate::page::cached::CachedPages;
use crate::reader::Reader;
use crate::sync::Arc;
use crate::xref::{XRef, XRefError, fallback, root_xref};

pub use crate::crypto::DecryptionError;
use crate::metadata::Metadata;

/// A PDF file.
pub struct Pdf {
    xref: Arc<XRef>,
    header_version: PdfVersion,
    pages: CachedPages,
    data: PdfData,
}

#[allow(clippy::len_without_is_empty)]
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
        let xref = match root_xref(data.clone(), password) {
            Ok(x) => x,
            Err(e) => match e {
                XRefError::Unknown => {
                    fallback(data.clone(), password).ok_or(LoadPdfError::Invalid)?
                }
                XRefError::Encryption(e) => return Err(LoadPdfError::Decryption(e)),
            },
        };
        let xref = Arc::new(xref);

        let pages = CachedPages::new(xref.clone()).ok_or(LoadPdfError::Invalid)?;

        Ok(Self {
            xref,
            header_version: version,
            pages,
            data,
        })
    }

    /// Return the number of objects present in the PDF file.
    pub fn len(&self) -> usize {
        self.xref.len()
    }

    /// Return an iterator over all objects defined in the PDF file.
    pub fn objects(&self) -> impl IntoIterator<Item = Object<'_>> {
        self.xref.objects()
    }

    /// Return the version of the PDF file.
    pub fn version(&self) -> PdfVersion {
        self.xref
            .trailer_data()
            .version
            .unwrap_or(self.header_version)
    }

    /// Return the underlying data of the PDF file.
    pub fn data(&self) -> &PdfData {
        &self.data
    }

    /// Return the pages of the PDF file.
    pub fn pages(&self) -> &Pages<'_> {
        self.pages.get()
    }

    /// Return the xref of the PDF file.
    pub fn xref(&self) -> &XRef {
        &self.xref
    }

    /// Return the metadata in the document information dictionary of the document.
    pub fn metadata(&self) -> &Metadata {
        self.xref.metadata()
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

#[cfg(test)]
mod tests {
    use crate::object::{Array, ObjectIdentifier, Stream};
    use crate::pdf::{Pdf, PdfVersion};

    #[test]
    fn issue_49() {
        let _ = Pdf::new(Vec::new());
    }

    #[test]
    fn pdf_version_header() {
        let data = std::fs::read("../tests/pdfs/other/version_header.pdf").unwrap();
        let pdf = Pdf::new(data).unwrap();

        assert_eq!(pdf.version(), PdfVersion::Pdf17);
    }

    #[test]
    fn pdf_version_catalog() {
        let data = std::fs::read("../tests/pdfs/other/version_catalog.pdf").unwrap();
        let pdf = Pdf::new(data).unwrap();

        assert_eq!(pdf.version(), PdfVersion::Pdf17);
    }

    fn pages_pdf(objects: &str) -> Pdf {
        let data = format!(
            "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
{objects}
trailer <</Root 1 0 R>>"
        );

        Pdf::new(data.into_bytes()).unwrap()
    }

    #[test]
    fn inline_page_with_reference_to_ancestor() {
        let pdf = pages_pdf(
            "2 0 obj <</Type/Pages/Kids 3 0 R>> endobj
3 0 obj [<</Type/Pages/Kids 4 0 R>>] endobj
4 0 obj [<</Type/Page/Ancestor 3 0 R>>] endobj",
        );
        let pages = pdf.pages();

        assert_eq!(pages.len(), 1);
        assert!(pages[0].raw().get::<Array<'_>>(b"Ancestor").is_some());
    }

    #[test]
    fn inline_page_tree_cycle() {
        let pdf = pages_pdf(
            "2 0 obj <</Type/Pages/Kids 3 0 R>> endobj
3 0 obj [<</Type/Page>> <</Type/Pages/Kids 4 0 R>>] endobj
4 0 obj [<</Type/Pages/Kids 3 0 R>> <</Type/Pages/Kids 4 0 R>>] endobj",
        );

        assert_eq!(pdf.pages().len(), 1);
    }

    #[test]
    fn page_replaced_by_a_repair() {
        let objects = "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R 4 0 R]>> endobj
3 0 obj <</Type/Page>> endobj
4 0 obj <</Type/Page>> endobj
3 0 obj 42 endobj
";
        let mut data = format!("{objects}xref\n1 4\n");
        for id in 1..4 {
            let offset = objects.find(&format!("{id} 0 obj")).unwrap();
            data += &format!("{offset:010} 00000 n \n");
        }
        // Object 4 has a wrong entry.
        data += &format!(
            "0000000000 00000 n \ntrailer <</Root 1 0 R>>\nstartxref\n{}\n%%EOF",
            objects.len()
        );

        assert_eq!(Pdf::new(data.into_bytes()).unwrap().pages().len(), 2);
    }

    #[test]
    fn shared_kids_found_by_a_repair() {
        let objects = "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R 5 0 R 4 0 R]>> endobj
3 0 obj <</Type/Pages/Kids 6 0 R>> endobj
4 0 obj <</Type/Pages/Kids 6 0 R>> endobj
5 0 obj <</Type/Page>> endobj
6 0 obj [<</Type/Page>>] endobj
";
        let mut data = format!("{objects}xref\n1 5\n");
        for id in 1..5 {
            let offset = objects.find(&format!("{id} 0 obj")).unwrap();
            data += &format!("{offset:010} 00000 n \n");
        }
        // Object 5 has a wrong entry and object 6 has none.
        data += &format!(
            "0000000000 00000 n \ntrailer <</Root 1 0 R>>\nstartxref\n{}\n%%EOF",
            objects.len()
        );

        assert_eq!(Pdf::new(data.into_bytes()).unwrap().pages().len(), 2);
    }

    #[test]
    fn xref_stream_in_encrypted_pdf() {
        let data = std::fs::read("../tests/pdfs/custom/catalog-in-objstm-aes.pdf").unwrap();
        let pdf = Pdf::new(data).unwrap();
        let stream = pdf
            .xref()
            .get::<Stream<'_>>(ObjectIdentifier::new(13, 0))
            .unwrap();

        assert_eq!(stream.decoded().unwrap().len(), 98);
    }
}
