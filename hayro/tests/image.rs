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
fn downscaled_without_skipped_columns() {
    let ramp = (0..20).map(|x| x * 10).collect::<Vec<u8>>();
    let pdf = PdfBuilder::with_content("10.2 0 0 10 0 0 cm /I Do", "/XObject << /I 5 0 R >>")
        .stream(
            5,
            "/Subtype /Image /Width 20 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            ramp,
        )
        .build();
    let pixmap = render(pdf);
    let row = (1..9)
        .map(|x| pixmap.sample(x, pixmap.height() - 5).r)
        .collect::<Vec<_>>();

    assert_eq!(row, [25, 45, 65, 85, 105, 125, 145, 165]);
}
