use crate::render;
use hayro_test_support::PdfBuilder;

fn multiply_in_group(entries: &str) -> [u8; 4] {
    let pdf =
        PdfBuilder::with_content("1 0 0 rg 0 0 100 100 re f /G Do", "/XObject << /G 5 0 R >>")
            .stream(
                5,
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
             /Group << /S /Transparency {entries} >> \
             /Resources << /ExtGState << /M << /BM /Multiply >> >> >>"
                ),
                "/M gs 0 1 0 rg 0 0 100 100 re f",
            );
    let color = render(pdf.build()).sample(50, 50);

    [color.r, color.g, color.b, color.a]
}

#[test]
fn non_isolated_blends_with_backdrop() {
    assert_eq!(multiply_in_group(""), [0, 0, 0, 255]);
}

#[test]
fn isolated_ignores_backdrop() {
    assert_eq!(multiply_in_group("/I true"), [0, 255, 0, 255]);
}
