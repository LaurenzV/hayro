//! Converts pages with the public API of `hayro-svg` and checks the resulting SVG.

mod background;

use hayro_interpret::InterpreterSettings;
use hayro_interpret::hayro_syntax::Pdf;
use hayro_svg::{RenderCache, SvgRenderSettings};

fn convert(data: Vec<u8>, settings: &SvgRenderSettings) -> String {
    let pdf = Pdf::new(data).unwrap();

    hayro_svg::convert(
        &pdf.page(0).unwrap(),
        &RenderCache::new(),
        &InterpreterSettings::default(),
        settings,
    )
}
