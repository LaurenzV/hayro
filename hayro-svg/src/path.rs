use crate::SvgRenderer;
use hayro_interpret::{DrawMode, DrawProps, FillRule};
use kurbo::{BezPath, Cap, PathEl, Rect, Shape};
use std::borrow::Cow;
use std::io;
use std::io::Write;

impl<'a> SvgRenderer<'a> {
    pub(crate) fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        if matches!(draw_mode, DrawMode::Invisible) {
            return;
        }

        let path = match draw_mode {
            // PDF paints no square caps on zero-length subpaths (ISO 32000-2 8.5.3.2), SVG does.
            DrawMode::Stroke(s) if s.line_cap == Cap::Square => {
                Cow::Owned(without_zero_length_subpaths(path))
            }
            _ => Cow::Borrowed(path),
        };

        self.xml.start_element("path");
        self.xml.write_attribute("d", &path.to_svg_f32());

        if matches!(draw_mode, DrawMode::Fill(FillRule::EvenOdd)) {
            self.xml.write_attribute("fill-rule", "evenodd");
        }

        self.write_mode_paint(
            draw_mode,
            &props.paint,
            || path.bounding_box(),
            props.transform,
        );
        self.write_transform(props.transform);
        self.xml.end_element();
    }

    pub(crate) fn draw_rect(&mut self, rect: &Rect, props: DrawProps<'a>, draw_mode: &DrawMode) {
        if matches!(draw_mode, DrawMode::Invisible) {
            return;
        }

        self.xml.start_element("rect");
        self.xml.write_attribute("x", &rect.x0);
        self.xml.write_attribute("y", &rect.y0);
        self.xml.write_attribute("width", &rect.width());
        self.xml.write_attribute("height", &rect.height());

        self.write_mode_paint(draw_mode, &props.paint, || *rect, props.transform);
        self.write_transform(props.transform);
        self.xml.end_element();
    }
}

fn without_zero_length_subpaths(path: &BezPath) -> BezPath {
    path.elements()
        .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
        .filter(|subpath| {
            let bbox = BezPath::from_vec(subpath.to_vec()).control_box();
            bbox.width() > 0.0 || bbox.height() > 0.0
        })
        .flatten()
        .copied()
        .collect()
}

pub(crate) trait BezPathExt {
    fn to_svg_f32(&self) -> String {
        let mut buffer = Vec::new();
        self.write_to_f32(&mut buffer).unwrap();
        String::from_utf8(buffer).unwrap()
    }

    fn write_to_f32<W: Write>(&self, writer: W) -> io::Result<()>;
}

impl BezPathExt for BezPath {
    fn write_to_f32<W: Write>(&self, mut writer: W) -> io::Result<()> {
        for (i, el) in self.elements().iter().enumerate() {
            if i > 0 {
                write!(writer, " ")?;
            }
            match *el {
                PathEl::MoveTo(p) => write!(writer, "M{},{}", p.x as f32, p.y as f32)?,
                PathEl::LineTo(p) => write!(writer, "L{},{}", p.x as f32, p.y as f32)?,
                PathEl::QuadTo(p1, p2) => write!(
                    writer,
                    "Q{},{} {},{}",
                    p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32
                )?,
                PathEl::CurveTo(p1, p2, p3) => write!(
                    writer,
                    "C{},{} {},{} {},{}",
                    p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32, p3.x as f32, p3.y as f32
                )?,
                PathEl::ClosePath => write!(writer, "Z")?,
            }
        }

        Ok(())
    }
}
