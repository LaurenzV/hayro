use crate::trace;
use hayro_test_support::PdfBuilder;

#[test]
fn tiling_pattern_that_draws_itself() {
    let pdf = PdfBuilder::with_content(
        "/Pattern cs /P scn 0 0 m 1 1 l f",
        "/Pattern << /P 5 0 R >>",
    )
    .stream(
        5,
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 \
         /Resources << /Pattern << /P 5 0 R >> >>",
        "/Pattern cs /P scn 0 0 m 1 1 l f 0 0 m 1 1 l f",
    );

    trace(pdf.build());
}

#[test]
fn deep_tiling_pattern_chain() {
    let first = PdfBuilder::with_content(
        "/Pattern cs /P scn 0 0 m 1 1 l f",
        "/Pattern << /P 5 0 R >>",
    );

    let pdf = (5..500).fold(first, |pdf, number| {
        pdf.stream(
            number,
            &format!(
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 \
                 /Resources << /Pattern << /P {} 0 R >> >>",
                number + 1
            ),
            "/Pattern cs /P scn 0 0 m 1 1 l f",
        )
    });

    trace(pdf.build());
}
