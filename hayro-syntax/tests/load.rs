use crate::{load, load_error};
use hayro_syntax::metadata::Metadata;
use hayro_syntax::object::DateTime;
use hayro_syntax::{LoadPdfError, PdfVersion};
use hayro_test_support::{PdfBuilder, read_pdf};

#[test]
fn empty_file() {
    assert_eq!(load_error([]), LoadPdfError::Invalid);
}

#[test]
fn version_in_header() {
    let pdf = load(PdfBuilder::new().build());

    assert_eq!(pdf.version(), PdfVersion::Pdf17);
}

#[test]
fn version_in_catalog() {
    let builder = PdfBuilder::new().catalog("/Version /2.0");

    assert_eq!(load(builder.build()).version(), PdfVersion::Pdf20);
}

#[test]
fn encrypted_metadata_in_object_stream() {
    let pdf = load(read_pdf("encrypted_metadata_in_object_stream"));
    let date = |minute, second| DateTime {
        year: 2025,
        month: 10,
        day: 26,
        hour: 16,
        minute,
        second,
        utc_offset_hour: 1,
        utc_offset_minute: 0,
    };

    assert_eq!(
        pdf.metadata(),
        Metadata {
            creation_date: Some(date(24, 17)),
            modification_date: Some(date(33, 30)),
            title: Some(Box::from(b"Encrypted Metadata".as_slice())),
            author: Some(Box::from(b"Max Mustermann".as_slice())),
            subject: None,
            keywords: None,
            creator: Some(Box::from(b"Typst 0.14.0".as_slice())),
            producer: None,
        }
    );
}
