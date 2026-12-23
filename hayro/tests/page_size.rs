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
