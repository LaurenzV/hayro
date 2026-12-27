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

#[test]
fn downscaled_to_whole_pixels() {
    // 100 / 180 * 180 is slightly above 100 in single precision.
    let row = [vec![0; 72], vec![255; 108]].concat();
    let pdf = PdfBuilder::with_content("100 0 0 100 0 0 cm /I Do", "/XObject << /I 5 0 R >>")
        .stream(
            5,
            "/Subtype /Image /Width 180 /Height 180 /ColorSpace /DeviceGray /BitsPerComponent 8",
            row.repeat(180),
        )
        .build();
    let pixmap = render(pdf);

    // The edge is between two pixels, so it has to look the same from both sides.
    for offset in 0..40 {
        let left = pixmap.sample(39 - offset, 50).r;
        let right = pixmap.sample(40 + offset, 50).r;

        assert!(left.abs_diff(255 - right) <= 1, "{left} {right}");
    }
}
