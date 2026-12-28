use crate::{id, load};
use hayro_syntax::object::Stream;
use hayro_test_support::PdfBuilder;

#[test]
fn jbig2_globals_chain() {
    let length = 100_000;
    let builder = (4..4 + length).fold(PdfBuilder::new(), |builder, number| {
        let entries = format!(
            "/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals {} 0 R >>",
            number + 1
        );

        builder.stream(number, &entries, "")
    });

    let pdf = load(builder.stream(4 + length, "", "").build());
    let stream = pdf.xref().get::<Stream<'_>>(id(4)).unwrap();

    let _ = stream.decoded();
}
