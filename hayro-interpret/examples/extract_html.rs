//! A small example that shows how you can extract unicode characters from
//! glyphs. Please note that Unicode extraction is still experimental, so it
//! might not work fully correctly in certain cases. Note also that generating
//! div elements for every single character is clearly not desirable and there
//! should be some word/sentence merging algorithm in-place, but this is
//! out-of-scope for this example.

use hayro_interpret::{
    Context, Cx, Device, InterpreterCache, InterpreterSettings, ShownText, interpret_page,
};
use hayro_syntax::Pdf;

use std::fmt::Write;

use hayro_cmap::BfString;
use kurbo::{Affine, Point};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let relative_path = args
        .get(1)
        .expect("Please provide a relative path to the PDF file as the first argument");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative_path);
    let data = std::fs::read(path).unwrap();

    let pdf = Pdf::new(data).unwrap();

    let settings = InterpreterSettings::default();
    let cache = InterpreterCache::new();
    let mut context = Context::new(&cache, pdf.xref(), settings);

    // Run everything!
    let page = &pdf.pages()[0];

    let mut extractor = TextExtractor {
        dimensions: page.render_dimensions(),
        ..Default::default()
    };

    writeln!(extractor.text, "<meta charset='utf-8' /> ").unwrap();
    writeln!(extractor.text, "<!-- page {} -->", 0).unwrap();
    writeln!(
        extractor.text,
        "<div id='page{}' style='position: relative; width: {}px; height: {}px; border: 1px black solid'>",
        0,
        extractor.dimensions.0,
        extractor.dimensions.1
    ).unwrap();

    interpret_page(page, &mut context, &mut extractor);

    writeln!(extractor.text, "</div>").unwrap();

    print!("{}", extractor.text);
}

#[derive(Default)]
struct TextExtractor {
    text: String,
    dimensions: (f32, f32),
}

/// Implement `Device` for `TextExtractor`. We only need `show_text`, which is called for every
/// text-showing operator, and extract Unicode text from its glyphs.
impl<'a> Device<'a> for TextExtractor {
    fn show_text(&mut self, text: &ShownText<'_, 'a>, cx: &Cx<'_, 'a>) {
        for glyph in text.glyphs() {
            if let Some(unicode_char) = text.unicode(glyph) {
                // Apply vertical flip transformation to combined transform
                // to place origin at top-left corner.
                let flip_transform = Affine::translate((0.0, self.dimensions.1 as f64))
                    * Affine::scale_non_uniform(1.0, -1.0);
                let transform = flip_transform * cx.state().ctm() * glyph.transform();
                let position = transform * Point::ZERO;

                writeln!(
                    self.text,
                    "<div style='position: absolute; color: black; left: {}px; top: {}px; font-size: {}pt'>{}</div>",
                    position.x, position.y, 6, match unicode_char {
                        BfString::Char(c) => c.to_string(),
                        BfString::String(s) => s
                    }
                ).unwrap();
            } else {
                // Fallback for glyphs without Unicode mapping.
                self.text.push('�');
            }
        }
    }
}
