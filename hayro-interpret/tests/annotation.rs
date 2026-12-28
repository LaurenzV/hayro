use crate::trace;
use hayro_test_support::PdfBuilder;

fn trace_annotation(page_rotation: u32, entries: &str) -> Vec<String> {
    let pdf = PdfBuilder::new()
        .page(&format!(
            "/MediaBox [0 0 100 100] /Rotate {page_rotation} /Annots [4 0 R]"
        ))
        .object(
            4,
            format!("<< /Type /Annot /Rect [50 40 60 60] /AP << /N 5 0 R >> {entries} >>"),
        )
        .stream(5, "/Subtype /Form /BBox [0 0 10 20]", "");

    trace(pdf.build())
}

#[test]
fn rotation_with_page() {
    assert_eq!(
        trace_annotation(90, "/Subtype /Stamp"),
        ["clip M40,50 L40,40 L60,40 L60,50 Z", "pop clip"]
    );
}

#[test]
fn no_rotate() {
    for (page_rotation, clip) in [
        (0, "clip M50,40 L60,40 L60,60 L50,60 Z"),
        (90, "clip M60,30 L70,30 L70,50 L60,50 Z"),
        (180, "clip M50,20 L60,20 L60,40 L50,40 Z"),
        (270, "clip M40,30 L50,30 L50,50 L40,50 Z"),
    ] {
        for entries in ["/Subtype /Stamp /F 16", "/Subtype /Text"] {
            assert_eq!(
                trace_annotation(page_rotation, entries),
                [clip, "pop clip"],
                "{page_rotation} {entries}"
            );
        }
    }
}
