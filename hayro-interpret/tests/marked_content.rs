use crate::trace;
use hayro_test_support::PdfBuilder;

#[test]
fn property_lists() {
    let pdf = PdfBuilder::with_content(
        "/P << /MCID 0 >> BDC EMC /Span /S BDC /Artifact BMC EMC EMC",
        "/Properties << /S << /MCID 1 /ActualText (fi) >> >>",
    );

    assert_eq!(
        trace(pdf.build()),
        [
            "begin P /MCID 0",
            "end",
            r#"begin Span /ActualText "fi" /MCID 1"#,
            "begin Artifact",
            "end",
            "end",
        ]
    );
}
