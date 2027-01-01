//! Renders pages with the public API of `hayro`.

mod image;
mod page_size;
mod pattern;
mod shading;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::Pixmap;
use hayro::{PixmapSettings, RenderCache, RenderSettings};

fn render(pdf: Vec<u8>) -> Pixmap {
    let pdf = Pdf::new(pdf).unwrap();

    hayro::render(
        &pdf.page(0).unwrap(),
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings::default(),
    )
}
