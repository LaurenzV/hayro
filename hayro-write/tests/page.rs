use crate::extract;
use hayro_test_support::{PdfBuilder, read_pdf};
use hayro_write::ExtractionQuery;
use hayro_write::hayro_syntax::Filter;
use hayro_write::hayro_syntax::object::dict::keys::{DECODE_PARMS, FILTER, FONT, RESOURCES};
use hayro_write::hayro_syntax::object::{Dict, Stream};

#[test]
fn duplicated_page() {
    let (_, pages) = extract(
        PdfBuilder::new().build(),
        &[ExtractionQuery::Page(0), ExtractionQuery::Page(0)],
    );

    assert_ne!(pages[0], pages[1]);
}

#[test]
fn reference_to_missing_object() {
    let data = PdfBuilder::with_content("", "/Font << /F1 5 0 R /F2 9 0 R >>")
        .object(5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .build();

    let (pdf, _) = extract(data, &[ExtractionQuery::Page(0)]);
    let resources = pdf
        .page(0)
        .unwrap()
        .raw()
        .get::<Dict<'_>>(RESOURCES)
        .unwrap();
    let fonts = resources.get::<Dict<'_>>(FONT).unwrap();

    assert_eq!(fonts.to_string(), "<< /F1 5 0 R /F2 null >>");
}

#[test]
fn streams_with_crypt_filters() {
    let (pdf, _) = extract(read_pdf("crypt_filters"), &[ExtractionQuery::Page(0)]);
    let x_objects = &pdf.page(0).unwrap().resources().x_objects;

    let flate = x_objects.get::<Stream<'_>>(b"A").unwrap();
    assert_eq!(flate.filters().as_slice(), [Filter::FlateDecode]);
    assert_eq!(
        flate.decoded().unwrap().as_ref(),
        b"0.9 0.5 0 rg 30 25 60 60 re f"
    );

    let rc4 = x_objects.get::<Stream<'_>>(b"B").unwrap();
    assert!(!rc4.dict().contains_key(FILTER));
    assert!(!rc4.dict().contains_key(DECODE_PARMS));
    assert_eq!(
        rc4.decoded().unwrap().as_ref(),
        b"0.6 0 0.6 rg 150 25 60 60 re f"
    );
}
