use crate::path::BezPathExt;
use crate::{Id, SvgRenderer, hash128};
use hayro_interpret::FillRule;
use kurbo::{BezPath, Rect};

impl SvgRenderer<'_> {
    pub(crate) fn push_clip(&mut self, key: u128, shape: impl FnOnce() -> ClipShape) {
        let parent = self.active_clips.last().copied();
        let clip_id = self
            .clip_paths
            .insert_with(hash128(&(key, parent)), || CachedClipPath {
                parent,
                shape: shape(),
            });

        self.active_clips.push(clip_id);
    }

    pub(crate) fn write_clip_path_defs(&mut self) {
        if self.clip_paths.is_empty() {
            return;
        }

        self.xml.start_element("defs");
        self.xml.write_attribute("id", "clip-path");

        for (id, clip_path) in self.clip_paths.iter() {
            self.xml.start_element("clipPath");
            self.xml.write_attribute("id", &id);

            if let Some(parent) = clip_path.parent {
                self.xml
                    .write_attribute_fmt("clip-path", format_args!("url(#{parent})"));
            }

            match &clip_path.shape {
                ClipShape::Path(path, fill_rule) => {
                    self.xml.start_element("path");
                    self.xml.write_attribute("d", &path.to_svg_f32());

                    if *fill_rule == FillRule::EvenOdd {
                        self.xml.write_attribute("clip-rule", "evenodd");
                    }

                    self.xml.end_element();
                }
                ClipShape::Rect(rect) => {
                    self.xml.start_element("rect");
                    self.xml.write_attribute("x", &rect.x0);
                    self.xml.write_attribute("y", &rect.y0);
                    self.xml.write_attribute("width", &rect.width());
                    self.xml.write_attribute("height", &rect.height());
                    self.xml.end_element();
                }
            }

            self.xml.end_element();
        }

        self.xml.end_element();
    }
}

pub(crate) struct CachedClipPath {
    pub(crate) parent: Option<Id>,
    pub(crate) shape: ClipShape,
}

pub(crate) enum ClipShape {
    Path(BezPath, FillRule),
    Rect(Rect),
}
