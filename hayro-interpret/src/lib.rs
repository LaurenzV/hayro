/*!
A crate for interpreting PDF files.

This crate provides an abstraction to interpret the content of a PDF file and pass its graphics
objects to a [`Device`], which clients can implement as needed. A [`RenderDevice`] turns them
into drawing calls on a [`Painter`], which allows you, for example, to render PDF files to
bitmaps (which is what the `hayro` crate does), or other formats such as SVG.

It should be noted that this crate is still very much in development. Therefore it currently
lacks pretty much any documentation on how to use it. Its current API also only really makes it
useful for rendering to PNG or SVG, though this will be improved upon in the future.

# Examples
See the `examples` folder on the GitHub repository. Apart from that, you can also consult
the implementation of `hayro` and `hayro-svg` to get an idea on how to use this crate.

# Safety
This crate forbids unsafe code via a crate-level attribute.

# Cargo features
This crate has two default features:
- `embed-fonts`: PDF processors are required to support 14 predefined fonts that do not need to be
  embedded into a PDF file. If you enable this feature, hayro will embed a (permissively-licensed)
  substitute for each font, so that you don't have to implement your custom font loading logic. This
  will add around ~240KB to your binary.
- `embed-cmaps`: Embed the 61 predefined cmaps, so that you don't have to implement your custom
  cmap loading logic. This will add around ~250KB to your binary.
*/

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cache;
mod context;
mod convert;
mod device;
mod function;
mod interpret;
mod ocg;
mod painter;
mod settings;
mod types;
mod x_object;

pub mod color;
pub mod font;
pub mod pattern;
pub mod shading;
pub mod util;

pub use cache::CacheKey;
pub use context::*;
pub use device::*;
pub use function::{ActiveTransferFunction, Function, TransferFunction};
pub use hayro_cmap;
pub use hayro_syntax;
pub use interpret::state::{PaintState, TextRenderMode, TextState};
pub use interpret::text::{ShownText, TextItem};
pub use interpret::{Annotation, interpret, interpret_page};
pub use kurbo;
pub use painter::*;
pub use settings::*;
pub use shading::Shading;
pub use shading::{encode, gradient};
pub use types::*;
pub use util::{RectExt, TransformExt};
pub use x_object::soft_mask::*;
pub use x_object::{Form, Group, Image};

#[cfg(test)]
mod tests {
    use crate::font::{Glyph, GlyphRun};
    use crate::pattern::Pattern;
    use crate::{
        CacheKey, Content, Context, Cx, Descend, Device, DrawMode, DrawProps, FillRule, Image,
        InterpreterCache, InterpreterSettings, Painter, PathOp, RenderDevice, ShownText, Tee,
        TextItem, TransparencyGroup, interpret_page,
    };
    use hayro_cmap::BfString;
    use hayro_syntax::Pdf;
    use kurbo::{Affine, BezPath, Rect};
    use std::sync::Arc;

    fn pdf(resources: &str, content: &str, objects: &str) -> Pdf {
        let data = format!(
            "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << {resources} >> /Contents 4 0 R >> endobj\n\
4 0 obj << /Length {} >> stream\n{content}\nendstream\nendobj\n\
6 0 obj << /Type /OCG /Name (Hidden) >> endobj\n\
{objects}\
trailer << /Root 1 0 R >>\n%%EOF",
            content.len() + 1
        );

        Pdf::new(data.into_bytes()).unwrap()
    }

    fn run<'a>(pdf: &'a Pdf, device: &mut impl Device<'a>) {
        let settings = InterpreterSettings {
            font_resolver: Arc::new(|_| None),
            cmap_resolver: Arc::new(|_| None),
            warning_sink: Arc::new(|_| {}),
        };
        let cache = InterpreterCache::new();
        let mut ctx = Context::new(&cache, pdf.xref(), settings);
        interpret_page(&pdf.pages()[0], &mut ctx, device);
    }

    const HELVETICA: &str =
        "/Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>";

    #[derive(Default)]
    struct TextRecorder {
        text: String,
        strings: Vec<Vec<u8>>,
        adjustments: Vec<f32>,
        x_positions: Vec<f64>,
        font_sizes: Vec<f32>,
    }

    impl<'a> Device<'a> for TextRecorder {
        fn show_text(&mut self, text: &ShownText<'_, 'a>, cx: &Cx<'_, 'a>) {
            for item in text.items() {
                match item {
                    TextItem::String(string) => self.strings.push(string.to_vec()),
                    TextItem::Adjustment(adjustment) => self.adjustments.push(adjustment),
                }
            }

            for glyph in text.glyphs() {
                let transform = cx.state().ctm() * glyph.transform();
                self.x_positions.push(transform.translation().x);
                if let Glyph::Outline(outline) = text.glyph(glyph) {
                    assert!(outline.outline().is_empty());
                }
                if let Some(BfString::Char(c)) = text.unicode(glyph) {
                    self.text.push(c);
                }
            }

            self.font_sizes.push(cx.state().text().font_size());
        }
    }

    #[test]
    fn interpret_standard_font_without_font_resolver_data() {
        let pdf = pdf(HELVETICA, "BT /F1 10 Tf 10 50 Td (Hi) Tj ET", "");
        let mut recorder = TextRecorder::default();
        run(&pdf, &mut recorder);

        assert_eq!(recorder.text, "Hi");
        assert_eq!(recorder.x_positions.len(), 2);
        assert!((recorder.x_positions[0] - 10.0).abs() < 1e-3);
        assert!((recorder.x_positions[1] - 17.22).abs() < 1e-2);
    }

    #[test]
    fn show_text_reports_operands_and_text_state() {
        let content = "BT /F1 10 Tf 2 0 0 2 0 0 cm 10 20 Td [(A) -500 (B)] TJ 12 TL (C) ' ET";
        let pdf = pdf(HELVETICA, content, "");
        let mut recorder = TextRecorder::default();
        run(&pdf, &mut recorder);

        assert_eq!(
            recorder.strings,
            [b"A".to_vec(), b"B".to_vec(), b"C".to_vec()]
        );
        assert_eq!(recorder.adjustments, [-500.0]);
        assert_eq!(recorder.font_sizes, [10.0, 10.0]);
        assert_eq!(recorder.text, "ABC");
        assert!((recorder.x_positions[0] - 20.0).abs() < 1e-3);
        assert!((recorder.x_positions[1] - (20.0 + 2.0 * (6.67 + 5.0))).abs() < 1e-1);
        assert!((recorder.x_positions[2] - 20.0).abs() < 1e-3);
    }

    #[derive(Default)]
    struct PathRecorder {
        visible: Vec<bool>,
        forms: usize,
    }

    impl<'a> Device<'a> for PathRecorder {
        fn begin_content(&mut self, content: &Content<'_, 'a>, _: &Cx<'_, 'a>) -> Descend {
            if matches!(content, Content::Form(_)) {
                self.forms += 1;
            }

            Descend::Yes
        }

        fn paint_path(&mut self, _: &BezPath, op: PathOp, cx: &Cx<'_, 'a>) {
            if op != PathOp::None {
                self.visible.push(cx.is_visible());
            }
        }
    }

    #[test]
    fn hidden_optional_content_reaches_devices() {
        let pdf = pdf(
            "/Properties << /OC1 6 0 R >>",
            "0 0 10 10 re f /OC /OC1 BDC 0 0 10 10 re f EMC",
            "",
        );
        let mut recorder = PathRecorder::default();
        run(&pdf, &mut recorder);

        assert_eq!(recorder.visible, [true, false]);
    }

    #[derive(Default)]
    struct FillRecorder(Vec<Vec<f32>>);

    impl<'a> Device<'a> for FillRecorder {
        fn paint_path(&mut self, _: &BezPath, _: PathOp, cx: &Cx<'_, 'a>) {
            if let Some(Pattern::Tiling(pattern)) = cx.state().fill().pattern() {
                pattern.interpret(self);
            } else {
                self.0.push(cx.state().fill().components().to_vec());
            }
        }

        fn show_text(&mut self, text: &ShownText<'_, 'a>, _: &Cx<'_, 'a>) {
            for glyph in text.glyphs() {
                if let Glyph::Type3(glyph) = text.glyph(glyph) {
                    glyph.interpret(self);
                }
            }
        }
    }

    #[test]
    fn uncolored_content_starts_with_the_color_it_is_painted_with() {
        let objects = "7 0 obj << /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 5 5] \
/XStep 5 /YStep 5 /Resources << >> /Length 21 >> stream\n\
0 1 0 rg 0 0 5 5 re f\n\
endstream\nendobj\n\
8 0 obj << /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] \
/FirstChar 65 /LastChar 65 /Widths [1] /Encoding << /Differences [65 /A] >> \
/CharProcs << /A 9 0 R >> /Resources << >> >> endobj\n\
9 0 obj << /Length 36 >> stream\n\
1 0 0 0 1 1 d1 0 1 0 rg 0 0 1 1 re f\n\
endstream\nendobj\n";
        let pdf = pdf(
            "/ColorSpace << /C [/Pattern /DeviceRGB] >> /Pattern << /P 7 0 R >> /Font << /F 8 0 R >>",
            "/C cs 1 0 0 /P scn 0 0 9 9 re f 0 0 1 rg BT /F 10 Tf (A) Tj ET",
            objects,
        );
        let mut recorder = FillRecorder::default();
        run(&pdf, &mut recorder);

        assert_eq!(recorder.0, [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
    }

    struct SkipForms;

    impl<'a> Device<'a> for SkipForms {
        fn begin_content(&mut self, content: &Content<'_, 'a>, _: &Cx<'_, 'a>) -> Descend {
            match content {
                Content::Form(_) => Descend::Skip,
                _ => Descend::Yes,
            }
        }

        fn paint_path(&mut self, _: &BezPath, _: PathOp, _: &Cx<'_, 'a>) {
            panic!("the form was skipped");
        }
    }

    #[test]
    fn tee_descends_if_one_device_does() {
        let form = "7 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 14 >> stream\n\
0 0 5 5 re f\n\
endstream\nendobj\n";
        let pdf = pdf("/XObject << /X1 7 0 R >>", "/X1 Do", form);
        let mut tee = Tee::new(SkipForms, PathRecorder::default());
        run(&pdf, &mut tee);

        let (_, recorder) = tee.into_inner();
        assert_eq!(recorder.forms, 1);
        assert_eq!(recorder.visible, [true]);
    }

    #[test]
    fn unit_device_does_not_descend() {
        let pdf = pdf("", "0 0 5 5 re f", "");
        let mut recorder = DescendRecorder {
            device: Tee::new((), ()),
            descends: Vec::new(),
        };
        run(&pdf, &mut recorder);

        assert_eq!(recorder.descends, [Descend::Skip]);
    }

    struct DescendRecorder<D> {
        device: D,
        descends: Vec<Descend>,
    }

    impl<'a, D: Device<'a>> Device<'a> for DescendRecorder<D> {
        fn begin_content(&mut self, content: &Content<'_, 'a>, cx: &Cx<'_, 'a>) -> Descend {
            let descend = self.device.begin_content(content, cx);
            self.descends.push(descend);

            descend
        }
    }

    #[derive(Default)]
    struct MaskRecorder(Vec<u128>);

    impl<'a> Painter<'a> for MaskRecorder {
        fn draw_path(&mut self, _: &BezPath, props: DrawProps<'a>, _: &DrawMode) {
            self.0.push(props.soft_mask.unwrap().cache_key());
        }

        fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}
        fn draw_image(&mut self, _: &Image<'_>, _: DrawProps<'a>) {}
        fn push_clip_path(&mut self, _: &BezPath, _: FillRule) {}
        fn pop_clip(&mut self) {}
        fn push_transparency_group(&mut self, _: TransparencyGroup<'a>) {}
        fn pop_transparency_group(&mut self) {}
    }

    #[test]
    fn soft_mask_is_shared_between_later_clips() {
        let mask = "7 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 200 100] \
/Group << /S /Transparency /CS /DeviceGray >> /Length 14 >> stream\n\
0 0 5 5 re f\n\
endstream\nendobj\n";
        let pdf = pdf(
            "/ExtGState << /G << /SMask << /S /Luminosity /G 7 0 R >> >> >>",
            "/G gs q 0 0 10 10 re W n 0 0 5 5 re f Q q 20 0 10 10 re W n 0 0 5 5 re f Q \
0 0 50 50 re W n /G gs 0 0 5 5 re f",
            mask,
        );
        let viewport = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut device = RenderDevice::new(MaskRecorder::default(), Affine::IDENTITY, viewport);
        run(&pdf, &mut device);

        let MaskRecorder(keys) = device.into_painter();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], keys[1]);
        assert_ne!(keys[0], keys[2]);
    }
}
