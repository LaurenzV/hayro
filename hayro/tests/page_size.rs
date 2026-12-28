use crate::render;
use hayro_test_support::PdfBuilder;

fn page(width: u32, height: u32) -> Vec<u8> {
    PdfBuilder::new()
        .page(&format!("/MediaBox [0 0 {width} {height}]"))
        .build()
}

#[test]
fn too_wide() {
    render(page(95276, 9));
}

#[test]
fn too_high() {
    render(page(9, 95276));
}

#[test]
fn smaller_than_a_pixel() {
    let pixmap = render(PdfBuilder::new().page("/MediaBox [0 0 0.8 0.8]").build());

    assert_eq!((pixmap.width(), pixmap.height()), (1, 1));
}
