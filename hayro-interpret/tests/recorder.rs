use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::object::Dict;
use hayro_interpret::kurbo::Affine;
use hayro_interpret::pattern::Pattern;
use hayro_interpret::{
    ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, Paint, Path, TransparencyGroup,
};
use std::fmt::Write;

#[derive(Default)]
pub(crate) struct Recorder {
    pub(crate) trace: Vec<String>,
    pub(crate) text: String,
}

impl Recorder {
    fn line(&mut self, line: impl Into<String>) {
        self.trace.push(line.into());
    }

    fn paint(&mut self, paint: &Paint<'_>) -> String {
        match paint {
            Paint::Color(color) => {
                let [r, g, b, _] = color.to_rgba().to_rgba8();

                format!("#{r:02x}{g:02x}{b:02x}")
            }
            Paint::Pattern(pattern) => {
                if let Pattern::Tiling(tiling) = &**pattern {
                    tiling.interpret(self, Affine::IDENTITY);
                }

                "pattern".to_string()
            }
        }
    }
}

impl<'a> Device<'a> for Recorder {
    fn draw_path(&mut self, path: &Path, props: DrawProps<'a>, _: &DrawMode) {
        let paint = self.paint(&props.paint);
        self.line(format!("path {paint} {}", path.to_svg()));
    }

    fn push_clip_path(&mut self, clip_path: &ClipPath) {
        self.line(format!("clip {}", clip_path.path.to_svg()));
    }

    fn push_transparency_group(&mut self, _: TransparencyGroup<'a>) {
        self.line("group");
    }

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in glyph_run.glyphs() {
            match glyph.as_unicode() {
                Some(BfString::Char(c)) => self.text.push(c),
                Some(BfString::String(s)) => self.text.push_str(&s),
                None => self.text.push(char::REPLACEMENT_CHARACTER),
            }

            if let Glyph::Type3(type3) = &**glyph {
                type3.interpret(self, props.transform, glyph.transform(), &props.paint);
            }
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}

    fn pop_clip(&mut self) {
        self.line("pop clip");
    }

    fn pop_transparency_group(&mut self) {
        self.line("pop group");
    }

    fn begin_marked_content(&mut self, tag: &[u8], properties: Option<&Dict<'_>>) {
        let mut line = format!("begin {}", String::from_utf8_lossy(tag));

        for (key, value) in properties
            .iter()
            .flat_map(|properties| properties.entries())
        {
            write!(line, " {key} {value}").unwrap();
        }

        self.line(line);
    }

    fn end_marked_content(&mut self) {
        self.line("end");
    }
}
