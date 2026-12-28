use crate::render;
use hayro_test_support::PdfBuilder;

fn image(content: &str, samples: &[u8]) -> Vec<u8> {
    PdfBuilder::with_content(content, "/XObject << /I 5 0 R >>")
        .stream(
            5,
            "/Subtype /Image /Width 1 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
            samples,
        )
        .build()
}

#[test]
fn enormous_scale() {
    render(image(
        "1000000 0 0 1 0 50 cm /I Do",
        &[255, 0, 0, 255, 0, 0],
    ));
}

#[test]
fn missing_rows() {
    render(image("100 0 0 100 0 0 cm /I Do", &[255, 0, 0]));
}
