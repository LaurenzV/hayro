use crate::fonts::interpreter_settings;
use crate::harness::runner::Test;
use crate::render::load_pdf;
use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::kurbo::{Affine, BezPath, Rect};
use hayro::hayro_interpret::{
    ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    TransparencyGroup, interpret_page,
};
use hayro_syntax::object::dict::keys::BASE_FONT;
use hayro_syntax::object::{Dict, Name, Object};
use std::fmt::Write;

pub(crate) fn tests() -> Vec<Test> {
    let texts = [
        ("glyph_names", "Menu: Waffles, Café & Coffee-Shop"),
        ("type3_glyph_names", "Hello, Type 3!"),
        ("zapf_dingbats", "✔ ★ ☎"),
        ("tex_glyph_names", "⌊ℓ⌋"),
        (
            "marked_content",
            r#"<P /MCID 0>Hi</><Span /MCID 1 /ActualText "fi">x</><Artifact>.</>"#,
        ),
        ("clip_mode", "Clip and fill"),
        ("to_unicode_cid_ranges", "HI"),
        ("embedded_cid_font_ucs2", "가나다あいう"),
    ];

    texts
        .into_iter()
        .map(|(name, expected)| {
            Test::unit(format!("text::{name}"), move || {
                assert_eq!(page_text(&format!("pdfs/text/{name}.pdf")), expected);
            })
        })
        .chain([
            Test::unit("text::symbolic_truetype", symbolic_truetype),
            Test::unit("text::font_dict", font_dict),
        ])
        .collect()
}

fn symbolic_truetype() {
    let text = page_text("pdfs/custom/font_truetype_7.pdf");
    assert!(
        text.starts_with("١تﺎﻴﻠﻛ تاﺮﻴﻴﻐﺗ"),
        "unexpected text: {text}"
    );
}

fn font_dict() {
    let collector = collect("pdfs/text/embedded_cid_font_ucs2.pdf");
    assert_eq!(collector.1, ["TestKorea1", "TestJapan1"]);
}

fn page_text(path: &str) -> String {
    collect(path).0
}

fn collect(path: &str) -> TextCollector {
    let pdf = load_pdf(path);
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        Affine::IDENTITY,
        Rect::new(0.0, 0.0, 1.0, 1.0),
        &cache,
        pdf.xref(),
        interpreter_settings(),
    );
    let mut collector = TextCollector::default();
    interpret_page(&pdf.pages()[0], &mut context, &mut collector);

    collector
}

#[derive(Default)]
struct TextCollector(String, Vec<String>);

impl<'a> Device<'a> for TextCollector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: TransparencyGroup<'a>) {}
    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {
        if let Some(name) = glyph_run
            .font_dict()
            .and_then(|d| d.get::<Name<'_>>(BASE_FONT))
        {
            self.1.push(name.as_str().to_string());
        }
        for glyph in glyph_run.glyphs() {
            match glyph.as_unicode() {
                Some(BfString::Char(c)) => self.0.push(c),
                Some(BfString::String(s)) => self.0.push_str(&s),
                None => self.0.push(char::REPLACEMENT_CHARACTER),
            }
        }
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
    fn begin_marked_content(&mut self, tag: &[u8], properties: Option<&Dict<'_>>) {
        write!(self.0, "<{}", String::from_utf8_lossy(tag)).unwrap();
        if let Some(properties) = properties {
            for key in properties.keys() {
                let value = properties.get::<Object<'_>>(&key).unwrap();
                write!(self.0, " {key} {value}").unwrap();
            }
        }
        self.0.push('>');
    }
    fn end_marked_content(&mut self) {
        self.0.push_str("</>");
    }
}
