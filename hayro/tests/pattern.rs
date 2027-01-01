use crate::render;
use hayro_test_support::{PdfBuilder, check_peak_memory};

#[test]
fn tiling_with_huge_steps() {
    let pdf = PdfBuilder::with_content(
        "/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 5 0 R >>",
    )
    .stream(
        5,
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5000 /YStep 5000 \
         /Resources << >>",
        "0 0 5 5 re f",
    )
    .build();

    check_peak_memory(1_000_000, || render(pdf));
}
