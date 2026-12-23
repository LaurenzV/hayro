use crate::convert;
use hayro_svg::SvgRenderSettings;
use hayro_test_support::PdfBuilder;

#[test]
fn translucent() {
    let settings = SvgRenderSettings {
        bg_color: [255, 0, 0, 51],
    };
    let svg = convert(PdfBuilder::new().build(), &settings);

    assert!(svg.contains("background-color: rgba(255, 0, 0, 0.2);"));
}
