use crate::fonts::interpreter_settings;
use crate::harness::runner::Test;
use crate::render::load_pdf;
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{Context, Cx, Device, InterpreterCache, ShownText, interpret_page};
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
        .chain([Test::unit("text::symbolic_truetype", symbolic_truetype)])
        .collect()
}

fn symbolic_truetype() {
    let text = page_text("pdfs/custom/font_truetype_7.pdf");
    assert!(
        text.starts_with("١تﺎﻴﻠﻛ تاﺮﻴﻴﻐﺗ"),
        "unexpected text: {text}"
    );
}

fn page_text(path: &str) -> String {
    let pdf = load_pdf(path);
    let cache = InterpreterCache::new();
    let mut context = Context::new(&cache, pdf.xref(), interpreter_settings());
    let mut collector = TextCollector::default();
    interpret_page(&pdf.pages()[0], &mut context, &mut collector);

    collector.0
}

#[derive(Default)]
struct TextCollector(String);

impl<'a> Device<'a> for TextCollector {
    fn show_text(&mut self, text: &ShownText<'_, 'a>, _: &Cx<'_, 'a>) {
        for glyph in text.glyphs() {
            match text.unicode(glyph) {
                Some(BfString::Char(c)) => self.0.push(c),
                Some(BfString::String(s)) => self.0.push_str(&s),
                None => self.0.push(char::REPLACEMENT_CHARACTER),
            }
        }
    }

    fn begin_marked_content(
        &mut self,
        tag: &Name<'_>,
        properties: Option<&Dict<'_>>,
        _: &Cx<'_, 'a>,
    ) {
        write!(self.0, "<{}", String::from_utf8_lossy(tag)).unwrap();
        if let Some(properties) = properties {
            for key in properties.keys() {
                let value = properties.get::<Object<'_>>(&key).unwrap();
                write!(self.0, " {key} {value}").unwrap();
            }
        }
        self.0.push('>');
    }

    fn end_marked_content(&mut self, _: &Cx<'_, 'a>) {
        self.0.push_str("</>");
    }
}
