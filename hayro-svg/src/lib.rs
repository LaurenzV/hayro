/*!
A crate for converting PDF pages to SVG files.

This is the counterpart to [`hayro`](https://crates.io/crates/hayro), but allows you to export to
SVG instead of bitmap images. See the description of that crate for more information on the
supported features and limitations.

## Safety
This crate forbids unsafe code via a crate-level attribute.

## Cargo features
This crate has two default features:
- `embed-fonts`: See the description of [`hayro-interpret`](https://docs.rs/hayro-interpret/latest/hayro_interpret/#cargo-features) for more information.
- `embed-cmaps`: See the description of [`hayro-interpret`](https://docs.rs/hayro-interpret/latest/hayro_interpret/#cargo-features) for more information.
*/

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use crate::clip::{CachedClipPath, ClipShape};
use crate::glyph::CachedType3Glyph;
use crate::mask::MaskKind;
use crate::paint::{CachedShading, CachedShadingPattern, CachedTilingPattern};
use hayro_interpret::font::GlyphRun;
use hayro_interpret::gradient::SvgGradient;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::util::{Float32Ext, TransformExt};
use hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Path, SoftMask, StrokeProps, TransparencyGroup,
    interpret_page,
};
use kurbo::{Affine, BezPath, Cap, Join, Rect};
use rustc_hash::FxHashMap;
use siphasher::sip128::{Hasher128, SipHasher13};
use std::fmt;
use std::fmt::{Display, Formatter};
use std::hash::Hash;
use xmlwriter::{Options, XmlWriter};

pub use hayro_interpret;
pub use hayro_interpret::hayro_syntax;

mod clip;
mod glyph;
mod image;
mod mask;
mod paint;
mod path;

/// Convert the given page into an SVG string.
pub fn convert<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &SvgRenderSettings,
) -> String {
    let mut state = Context::new(
        page.initial_transform(true).to_kurbo(),
        Rect::new(
            0.0,
            0.0,
            page.render_dimensions().0 as f64,
            page.render_dimensions().1 as f64,
        ),
        &cache.interpreter_cache,
        page.xref(),
        interpreter_settings.clone(),
    );
    let mut device = SvgRenderer::new(page, render_settings.clone());
    device.write_header(page.render_dimensions());

    interpret_page(page, &mut state, &mut device);

    device.finish()
}

/// A cache used by the SVG converter.
#[derive(Default)]
pub struct RenderCache<'a> {
    pub(crate) interpreter_cache: InterpreterCache<'a>,
}

impl<'a> RenderCache<'a> {
    /// Create a new render cache.
    pub fn new() -> Self {
        Self {
            interpreter_cache: InterpreterCache::new(),
        }
    }
}

/// Settings to apply during SVG rendering.
#[derive(Debug, Clone)]
pub struct SvgRenderSettings {
    /// The background color of the SVG root element as [red, green, blue, alpha].
    pub bg_color: [u8; 4],
}

#[allow(clippy::derivable_impls)]
impl Default for SvgRenderSettings {
    fn default() -> Self {
        Self {
            bg_color: [0, 0, 0, 0],
        }
    }
}

struct SvgRenderer<'a> {
    pub(crate) render_settings: SvgRenderSettings,
    pub(crate) xml: XmlWriter,
    pub(crate) outline_glyphs: Deduplicator<BezPath>,
    pub(crate) type3_glyphs: Deduplicator<CachedType3Glyph<'a>>,
    pub(crate) clip_paths: Deduplicator<CachedClipPath>,
    pub(crate) masks: Deduplicator<MaskKind<'a>>,
    pub(crate) shadings: Deduplicator<CachedShading>,
    pub(crate) gradients: Deduplicator<SvgGradient>,
    pub(crate) shading_patterns: Deduplicator<CachedShadingPattern>,
    pub(crate) tiling_patterns: Deduplicator<CachedTilingPattern<'a>>,
    active_clips: Vec<Id>,
    pub(crate) dimensions: (f32, f32),
}

impl<'a> SvgRenderer<'a> {
    // Defs are written in `finish`, so this first runs `f` on a throwaway writer to register them.
    fn with_dummy(&mut self, f: impl FnOnce(&mut Self)) {
        let mut old_xml = std::mem::replace(&mut self.xml, XmlWriter::new(Options::default()));
        let old_clips = std::mem::take(&mut self.active_clips);
        f(self);
        self.active_clips = old_clips;
        std::mem::swap(&mut self.xml, &mut old_xml);
    }

    fn new(page: &'a Page<'a>, render_settings: SvgRenderSettings) -> Self {
        Self {
            render_settings,
            xml: XmlWriter::new(Options::default()),
            outline_glyphs: Deduplicator::new('g'),
            type3_glyphs: Deduplicator::new('e'),
            clip_paths: Deduplicator::new('c'),
            masks: Deduplicator::new('m'),
            shadings: Deduplicator::new('s'),
            gradients: Deduplicator::new('n'),
            shading_patterns: Deduplicator::new('v'),
            tiling_patterns: Deduplicator::new('t'),
            active_clips: Vec::new(),
            dimensions: page.render_dimensions(),
        }
    }

    fn write_header(&mut self, size: (f32, f32)) {
        let bg_color = self.render_settings.bg_color;

        self.xml.start_element("svg");
        self.xml
            .write_attribute_fmt("viewBox", format_args!("0 0 {} {}", size.0, size.1));
        self.xml
            .write_attribute_fmt("width", format_args!("{}", size.0));
        self.xml
            .write_attribute_fmt("height", format_args!("{}", size.1));
        self.xml
            .write_attribute("xmlns", "http://www.w3.org/2000/svg");
        self.xml
            .write_attribute("xmlns:xlink", "http://www.w3.org/1999/xlink");
        if bg_color[3] > 0 {
            self.xml.write_attribute(
                "style",
                &format!(
                    "background-color: rgba({}, {}, {}, {});",
                    bg_color[0],
                    bg_color[1],
                    bg_color[2],
                    f32::from(bg_color[3]) / 255.0
                ),
            );
        }
    }

    fn finish(mut self) -> String {
        self.write_glyph_defs();
        self.write_mask_defs();
        self.write_clip_path_defs();
        self.write_shading_defs();
        self.write_native_gradient_defs();
        self.write_shading_pattern_defs();
        self.write_tiling_pattern_defs();
        self.xml.end_element();
        self.xml.end_document()
    }
}

impl<'a> SvgRenderer<'a> {
    fn write_transform(&mut self, transform: Affine) {
        let c = transform.as_coeffs();
        let has_scale = !(c[0] as f32).is_nearly_equal(1.0) || !(c[3] as f32).is_nearly_equal(1.0);
        let has_skew = !(c[1] as f32).is_nearly_equal(0.0) || !(c[2] as f32).is_nearly_equal(0.0);
        let has_translate =
            !(c[4] as f32).is_nearly_equal(0.0) || !(c[5] as f32).is_nearly_equal(0.0);
        let is_identity = !has_scale && !has_skew && !has_translate;

        if !is_identity {
            let transform = match (has_scale, has_skew, has_translate) {
                (true, false, false) => {
                    format!("scale({} {})", c[0] as f32, c[3] as f32)
                }
                (false, false, true) => {
                    format!("translate({} {})", c[4] as f32, c[5] as f32)
                }
                _ => {
                    format!("matrix({})", convert_transform(&transform))
                }
            };

            self.xml.write_attribute("transform", &transform);
        }
    }

    fn write_stroke_properties(&mut self, stroke_props: &StrokeProps) {
        if !stroke_props.line_width.is_nearly_equal(1.0) {
            self.xml
                .write_attribute("stroke-width", &stroke_props.line_width);
        }

        match stroke_props.line_cap {
            Cap::Butt => {}
            Cap::Square => self.xml.write_attribute("stroke-linecap", "square"),
            Cap::Round => self.xml.write_attribute("stroke-linecap", "round"),
        }

        match stroke_props.line_join {
            Join::Bevel => self.xml.write_attribute("stroke-linejoin", "bevel"),
            Join::Miter => {}
            Join::Round => self.xml.write_attribute("stroke-linejoin", "round"),
        }

        if !stroke_props.miter_limit.is_nearly_equal(4.0) {
            self.xml
                .write_attribute("stroke-miterlimit", &stroke_props.miter_limit);
        }

        if !stroke_props.dash_offset.is_nearly_equal(0.0) {
            self.xml
                .write_attribute("stroke-dashoffset", &stroke_props.dash_offset);
        }

        if !stroke_props.dash_array.is_empty() {
            self.xml.write_attribute(
                "stroke-dasharray",
                &stroke_props
                    .dash_array
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<String>>()
                    .join(","),
            );
        }
    }

    fn with_group(
        &mut self,
        mask: Option<SoftMask<'a>>,
        blend_mode: BlendMode,
        func: impl FnOnce(&mut Self),
    ) {
        let push_group =
            mask.is_some() || blend_mode != BlendMode::Normal || !self.active_clips.is_empty();

        if push_group {
            self.push_transparency_group_inner(1.0, mask.map(MaskKind::SoftMask), blend_mode);
        }

        func(self);

        if push_group {
            self.pop_transparency_group();
        }
    }

    fn push_transparency_group_inner(
        &mut self,
        opacity: f32,
        mask: Option<MaskKind<'a>>,
        blend_mode: BlendMode,
    ) {
        let mask_id = mask.map(|m| self.get_mask_id(m));

        self.xml.start_element("g");

        if let Some(mask_id) = mask_id {
            self.xml
                .write_attribute_fmt("mask", format_args!("url(#{mask_id})"));
        }

        if blend_mode != BlendMode::Normal {
            let bm_name = match blend_mode {
                BlendMode::Normal => "normal",
                BlendMode::Multiply => "multiply",
                BlendMode::Screen => "screen",
                BlendMode::Overlay => "overlay",
                BlendMode::Darken => "darken",
                BlendMode::Lighten => "lighten",
                BlendMode::ColorDodge => "color-dodge",
                BlendMode::ColorBurn => "color-burn",
                BlendMode::HardLight => "hard-light",
                BlendMode::SoftLight => "soft-light",
                BlendMode::Difference => "difference",
                BlendMode::Exclusion => "exclusion",
                BlendMode::Hue => "hue",
                BlendMode::Saturation => "saturation",
                BlendMode::Color => "color",
                BlendMode::Luminosity => "luminosity",
            };

            self.xml
                .write_attribute("style", &format!("mix-blend-mode:{}", bm_name));
        }

        if !opacity.is_nearly_equal(1.0) {
            self.xml.write_attribute("opacity", &opacity.to_string());
        }

        if let Some(clip_id) = self.active_clips.last() {
            self.xml
                .write_attribute_fmt("clip-path", format_args!("url(#{clip_id})"));
        }
    }
}

impl<'a> Device<'a> for SvgRenderer<'a> {
    fn draw_path(&mut self, path: &Path, props: DrawProps<'a>, draw_mode: &DrawMode) {
        self.with_group(props.soft_mask.clone(), props.blend_mode, |r| {
            match (draw_mode, path.as_rect()) {
                (DrawMode::Fill(_), Some(rect)) => r.draw_rect(&rect, props, draw_mode),
                _ => Self::draw_path(r, path, props, draw_mode),
            }
        });
    }

    fn push_clip_path(&mut self, clip_path: &ClipPath) {
        if let Some(rect) = clip_path.path.as_rect() {
            self.push_clip(rect.cache_key(), || ClipShape::Rect(rect));
        } else {
            self.push_clip(clip_path.cache_key(), || {
                ClipShape::Path((*clip_path.path).clone(), clip_path.fill)
            });
        }
    }

    fn push_transparency_group(&mut self, group: TransparencyGroup<'a>) {
        self.push_transparency_group_inner(
            group.opacity,
            group.soft_mask.map(MaskKind::SoftMask),
            group.blend_mode,
        );
    }

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        self.with_group(props.soft_mask.clone(), props.blend_mode, |r| {
            Self::draw_glyph_run(r, glyph_run, props, draw_mode);
        });
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        self.with_group(props.soft_mask.clone(), props.blend_mode, |r| {
            let mut transform = props.transform;
            match image {
                Image::Stencil(s) => {
                    s.with_stencil(
                        |s, paint| {
                            transform *= Affine::scale_non_uniform(
                                s.scale_factors.0 as f64,
                                s.scale_factors.1 as f64,
                            );
                            Self::draw_stencil_image(r, s, transform, paint);
                        },
                        None,
                    );
                }
                Image::Raster(raster) => {
                    raster.with_rgba(
                        |image, alpha| {
                            let (sx, sy) = image.scale_factors();
                            transform *= Affine::scale_non_uniform(sx as f64, sy as f64);
                            Self::draw_rgba_image(r, image, transform, alpha);
                        },
                        None,
                    );
                }
            }
        });
    }

    fn pop_clip(&mut self) {
        self.active_clips.pop();
    }

    fn pop_transparency_group(&mut self) {
        self.xml.end_element();
    }
}

#[derive(Debug, Clone)]
struct Deduplicator<T> {
    kind: char,
    vec: Vec<T>,
    present: FxHashMap<u128, Id>,
}

impl<T> Deduplicator<T> {
    fn contains(&self, hash: u128) -> bool {
        self.present.contains_key(&hash)
    }

    fn insert_with<F>(&mut self, hash: u128, f: F) -> Id
    where
        F: FnOnce() -> T,
    {
        *self.present.entry(hash).or_insert_with(|| {
            let index = self.vec.len();
            self.vec.push(f());
            Id(self.kind, index as u64)
        })
    }

    fn insert(&mut self, value: T) -> Id {
        let index = self.vec.len();
        self.vec.push(value);
        Id(self.kind, index as u64)
    }

    fn iter(&self) -> impl Iterator<Item = (Id, &T)> {
        self.vec
            .iter()
            .enumerate()
            .map(|(i, v)| (Id(self.kind, i as u64), v))
    }

    fn is_empty(&self) -> bool {
        self.vec.is_empty()
    }

    fn new(kind: char) -> Self {
        Self {
            kind,
            vec: Vec::new(),
            present: FxHashMap::default(),
        }
    }
}

impl<T: Clone> Deduplicator<T> {
    fn entries(&self) -> Vec<(Id, T)> {
        self.iter().map(|(id, value)| (id, value.clone())).collect()
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct Id(char, u64);

impl Display for Id {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.0, self.1)
    }
}

fn convert_transform(transform: &Affine) -> String {
    transform
        .as_coeffs()
        .iter()
        .map(|c| (*c as f32).to_string())
        .collect::<Vec<String>>()
        .join(" ")
}

fn hash128<T: Hash + ?Sized>(value: &T) -> u128 {
    let mut state = SipHasher13::new();
    value.hash(&mut state);
    state.finish128().as_u128()
}

#[cfg(test)]
mod tests {
    use super::{RenderCache, SvgRenderSettings, convert};
    use hayro_interpret::InterpreterSettings;
    use hayro_interpret::hayro_syntax::Pdf;

    #[test]
    fn background_alpha() {
        let pdf = Pdf::new(
            b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >> endobj\n\
trailer << /Root 1 0 R >>\n%%EOF"
                .to_vec(),
        )
        .unwrap();
        let settings = SvgRenderSettings {
            bg_color: [255, 0, 0, 51],
        };
        let svg = convert(
            &pdf.pages()[0],
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &settings,
        );

        assert!(svg.contains("background-color: rgba(255, 0, 0, 0.2);"));
    }

    #[test]
    fn tiling_pattern_inside_clip() {
        let pdf = Pdf::new(
            b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
/Resources << /Pattern << /P 5 0 R >> >> >> endobj\n\
4 0 obj << /Length 86 >>\nstream\n\
q 10 10 180 180 re W n /Pattern cs /P scn 0 0 200 200 re f 1 .4 0 rg 0 0 200 16 re f Q\n\
endstream endobj\n\
5 0 obj << /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 \
/BBox [0 0 40 40] /XStep 40 /YStep 40 /Resources << >> /Length 42 >>\nstream\n\
0 0 20 20 re W n 0 .4 .8 rg 0 0 40 40 re f\n\
endstream endobj\n\
trailer << /Root 1 0 R >>\n%%EOF"
                .to_vec(),
        )
        .unwrap();
        let svg = convert(
            &pdf.pages()[0],
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &SvgRenderSettings::default(),
        );

        fn clip_refs(svg: &str) -> Vec<&str> {
            svg.split("clip-path=\"url(#")
                .skip(1)
                .map(|s| s.split_once(')').unwrap().0)
                .collect()
        }

        let (page, rest) = svg.split_once(r#"<defs id="clip-path">"#).unwrap();
        let (clips, patterns) = rest.split_once("</defs>").unwrap();
        let [outer, bbox, inner]: [&str; 3] = clips
            .split("<clipPath id=\"")
            .skip(1)
            .map(|s| s.split_once('"').unwrap().0)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();

        assert_eq!(clip_refs(page), [outer, outer]);
        assert_eq!(clip_refs(patterns), [inner]);
        assert_eq!(clip_refs(clips), [bbox]);
    }
}
