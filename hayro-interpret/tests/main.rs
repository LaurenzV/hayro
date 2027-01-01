//! Interprets pages with the public API of `hayro-interpret` and checks what they draw.

mod color;
mod graphics;
mod marked_content;
mod optional_content;
mod pattern;
mod recorder;
mod text;
mod x_object;

use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::kurbo::Rect;
use hayro_interpret::{
    Context, InterpreterCache, InterpreterSettings, TransformExt, interpret_page,
};
use hayro_test_support::PdfBuilder;
use recorder::Recorder;

fn trace(data: Vec<u8>) -> Vec<String> {
    record(data, InterpreterSettings::default()).trace
}

fn trace_content(content: impl AsRef<[u8]>, resources: &str) -> Vec<String> {
    trace(PdfBuilder::with_content(content, resources).build())
}

fn text(data: Vec<u8>) -> String {
    record(data, InterpreterSettings::default()).text
}

fn record(data: Vec<u8>, settings: InterpreterSettings) -> Recorder {
    let pdf = Pdf::new(data).unwrap();
    let cache = InterpreterCache::new();
    let page = &pdf.page(0).unwrap();
    let (width, height) = page.render_dimensions();
    let mut context = Context::new(
        page.initial_transform(false).to_kurbo(),
        Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        &cache,
        pdf.xref(),
        settings,
    );

    let mut recorder = Recorder::default();
    interpret_page(page, &mut context, &mut recorder);

    recorder
}
