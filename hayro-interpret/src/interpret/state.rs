use crate::color::{Color, ColorComponents, ColorSpace};
use crate::context::Context;
use crate::convert::{convert_dash_array, convert_line_cap, convert_line_join};
use crate::font::{CharCode, Font, UNITS_PER_EM};
use crate::function::{ActiveTransferFunction, Function, TransferFunction};
use crate::pattern::Pattern;
use crate::types::BlendMode;
use crate::x_object::soft_mask::SoftMask;
use crate::{Paint, StrokeProps};
use hayro_syntax::content::ops::{LineCap, LineJoin};
use hayro_syntax::object::dict::keys::{BM, CA, CA_NS, D, FONT, LC, LJ, LW, ML, SMASK, TR, TR2};
use hayro_syntax::object::{Array, Dict, Name, Number, Object};
use hayro_syntax::page::Resources;
use kurbo::{Affine, BezPath, Vec2};
use smallvec::smallvec;
use std::ops::Deref;

#[derive(Clone, Debug)]
pub(crate) struct State<'a> {
    pub(crate) ctm: Affine,
    pub(crate) stroke: PaintState<'a>,
    pub(crate) fill: PaintState<'a>,
    pub(crate) stroke_props: StrokeProps,
    pub(crate) text_state: TextState<'a>,
    pub(crate) compositing: CompositingState<'a>,
}

impl<'a> State<'a> {
    pub(crate) fn new(initial_transform: Affine) -> Self {
        Self {
            ctm: initial_transform,
            ..Self::default()
        }
    }
}

impl Default for State<'_> {
    fn default() -> Self {
        State {
            ctm: Affine::IDENTITY,
            stroke: PaintState::default(),
            fill: PaintState::default(),
            stroke_props: StrokeProps::default(),
            text_state: TextState::default(),
            compositing: CompositingState::default(),
        }
    }
}

pub(crate) fn handle_gs<'a>(
    dict: &Dict<'a>,
    context: &mut Context<'a>,
    parent_resources: &Resources<'a>,
) {
    for key in dict.keys() {
        handle_gs_single(dict, key.clone(), context, parent_resources);
    }
}

/// The text state parameters and the text matrices.
#[derive(Clone, Debug)]
pub struct TextState<'a> {
    pub(crate) char_space: f32,
    pub(crate) word_space: f32,
    pub(crate) horizontal_scaling: f32,
    pub(crate) leading: f32,
    pub(crate) font: Option<TextStateFont<'a>>,
    pub(crate) font_size: f32,
    pub(crate) rise: f32,
    pub(crate) render_mode: TextRenderMode,

    pub(crate) text_matrix: Affine,
    pub(crate) text_line_matrix: Affine,

    pub(crate) clip_paths: BezPath,
}

impl<'a> TextState<'a> {
    /// Return the font, or `None` if the fallback font is used.
    pub fn font(&self) -> Option<&Font<'a>> {
        match &self.font {
            Some(TextStateFont::Font(font)) => Some(font),
            _ => None,
        }
    }

    /// Return the font size.
    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Return the character spacing.
    pub fn char_spacing(&self) -> f32 {
        self.char_space
    }

    /// Return the word spacing.
    pub fn word_spacing(&self) -> f32 {
        self.word_space
    }

    /// Return the horizontal scaling in percent, as given by `Tz`.
    pub fn horizontal_scaling(&self) -> f32 {
        self.horizontal_scaling
    }

    /// Return the leading.
    pub fn leading(&self) -> f32 {
        self.leading
    }

    /// Return the text rise.
    pub fn rise(&self) -> f32 {
        self.rise
    }

    /// Return the text rendering mode.
    pub fn render_mode(&self) -> TextRenderMode {
        self.render_mode
    }

    /// Return the text matrix.
    pub fn text_matrix(&self) -> Affine {
        self.text_matrix
    }

    /// Return the text line matrix.
    pub fn text_line_matrix(&self) -> Affine {
        self.text_line_matrix
    }

    pub(crate) fn font_horizontal(&self) -> bool {
        self.font.as_ref().is_some_and(|f| f.is_horizontal())
    }

    pub(crate) fn adjustment(&self, adjustment: f32) -> Affine {
        let horizontal = self.font_horizontal();

        let horizontal_scaling = if horizontal {
            self.horizontal_scale_factor()
        } else {
            1.0
        };

        let scaled_adjustment = -adjustment / UNITS_PER_EM * self.font_size * horizontal_scaling;
        let (tx, ty) = if horizontal {
            (scaled_adjustment, 0.0)
        } else {
            (0.0, scaled_adjustment)
        };

        Affine::new([1.0, 0.0, 0.0, 1.0, tx as f64, ty as f64])
    }

    pub(crate) fn code_advance(&self, char_code: CharCode) -> Vec2 {
        let glyph_advance = self
            .font
            .as_ref()
            .map(|f| f.code_advance(char_code))
            .unwrap_or(Vec2::ZERO);
        let horizontal = self.font_horizontal();

        let word_space = if char_code == (CharCode { value: 32, len: 1 }) {
            self.word_space
        } else {
            0.0
        };

        let base_advance =
            |advance: f32| advance / UNITS_PER_EM * self.font_size + self.char_space + word_space;

        let tx = if horizontal {
            base_advance(glyph_advance.x as f32) * self.horizontal_scale_factor()
        } else {
            0.0
        };

        let ty = if !horizontal {
            base_advance(glyph_advance.y as f32)
        } else {
            0.0
        };

        Vec2::new(tx as f64, ty as f64)
    }

    pub(crate) fn temp_transform(&self) -> Affine {
        Affine::new([
            self.font_size as f64 * self.horizontal_scale_factor() as f64,
            0.0,
            0.0,
            self.font_size as f64,
            0.0,
            self.rise as f64,
        ])
    }

    fn horizontal_scale_factor(&self) -> f32 {
        self.horizontal_scaling / 100.0
    }
}

/// A text rendering mode, as set by `Tr`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextRenderMode {
    /// Fill text.
    #[default]
    Fill,
    /// Stroke text.
    Stroke,
    /// Fill, then stroke text.
    FillStroke,
    /// Neither fill nor stroke text.
    Invisible,
    /// Fill text and add it to the clipping path.
    FillAndClip,
    /// Stroke text and add it to the clipping path.
    StrokeAndClip,
    /// Fill, then stroke text and add it to the clipping path.
    FillAndStrokeAndClip,
    /// Add text to the clipping path.
    Clip,
}

impl TextRenderMode {
    /// Whether text is filled.
    pub fn fill(self) -> bool {
        matches!(
            self,
            Self::Fill | Self::FillStroke | Self::FillAndClip | Self::FillAndStrokeAndClip
        )
    }

    /// Whether text is stroked.
    pub fn stroke(self) -> bool {
        matches!(
            self,
            Self::Stroke | Self::FillStroke | Self::StrokeAndClip | Self::FillAndStrokeAndClip
        )
    }

    /// Whether text is added to the clipping path.
    pub fn clip(self) -> bool {
        matches!(
            self,
            Self::FillAndClip | Self::StrokeAndClip | Self::FillAndStrokeAndClip | Self::Clip
        )
    }

    pub(crate) fn from_i64(mode: i64) -> Self {
        match mode {
            1 => Self::Stroke,
            2 => Self::FillStroke,
            3 => Self::Invisible,
            4 => Self::FillAndClip,
            5 => Self::StrokeAndClip,
            6 => Self::FillAndStrokeAndClip,
            7 => Self::Clip,
            _ => Self::Fill,
        }
    }
}

impl Default for TextState<'_> {
    fn default() -> Self {
        Self {
            char_space: 0.0,
            word_space: 0.0,
            horizontal_scaling: 100.0,
            leading: 0.0,
            font: None,
            // Unspecified; defaulted to avoid an `Option`.
            font_size: 1.0,
            render_mode: TextRenderMode::default(),
            text_matrix: Affine::IDENTITY,
            text_line_matrix: Affine::IDENTITY,
            rise: 0.0,
            clip_paths: BezPath::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum TextStateFont<'a> {
    Font(Font<'a>),
    Fallback(Font<'a>),
}

impl<'a> Deref for TextStateFont<'a> {
    type Target = Font<'a>;

    fn deref(&self) -> &Self::Target {
        match self {
            TextStateFont::Font(f) => f,
            TextStateFont::Fallback(f) => f,
        }
    }
}

/// The colour state for filling or stroking.
#[derive(Clone, Debug)]
pub struct PaintState<'a> {
    pub(crate) color: ColorComponents,
    pub(crate) pattern: Option<Pattern<'a>>,
    pub(crate) color_space: ColorSpace,
    pub(crate) alpha: f32,
}

impl<'a> PaintState<'a> {
    /// Return the colour space.
    pub fn color_space(&self) -> &ColorSpace {
        &self.color_space
    }

    /// Return the colour components.
    pub fn components(&self) -> &[f32] {
        &self.color
    }

    /// Return the pattern, if a pattern colour is set.
    pub fn pattern(&self) -> Option<&Pattern<'a>> {
        self.pattern.as_ref()
    }

    /// Return the constant alpha.
    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    pub(crate) fn from_color(color: &Color) -> Self {
        Self {
            color: color.components().into(),
            pattern: None,
            color_space: color.color_space().clone(),
            alpha: 1.0,
        }
    }

    pub(crate) fn to_paint(&self, alpha: f32, root_transform: Affine) -> Paint<'a> {
        if !self.color_space.is_pattern() && self.pattern.is_none() {
            return Paint::Color(Color::new(
                self.color_space.clone(),
                self.color.clone(),
                alpha,
            ));
        }

        match self.pattern.clone() {
            Some(mut pattern) => {
                pattern.set_opacity(alpha);
                pattern.pre_concat_transform(root_transform);
                Paint::Pattern(Box::new(pattern))
            }
            None => Paint::Color(Color::new(ColorSpace::device_gray(), smallvec![0.0], 0.0)),
        }
    }
}

impl Default for PaintState<'_> {
    fn default() -> Self {
        Self {
            color: smallvec![0.0],
            pattern: None,
            color_space: ColorSpace::device_gray(),
            alpha: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PaintTarget {
    Fill,
    Stroke,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CompositingState<'a> {
    pub(crate) soft_mask: Option<SoftMask<'a>>,
    pub(crate) transfer_function: Option<ActiveTransferFunction>,
    pub(crate) blend_mode: BlendMode,
}

fn handle_gs_single<'a>(
    dict: &Dict<'a>,
    key: Name<'_>,
    context: &mut Context<'a>,
    parent_resources: &Resources<'a>,
) -> Option<()> {
    match key.deref() {
        LW => context.stroke_props_mut().line_width = dict.get::<f32>(LW)?,
        LC => {
            context.stroke_props_mut().line_cap =
                convert_line_cap(LineCap(dict.get::<Number>(LC)?));
        }
        LJ => {
            context.stroke_props_mut().line_join =
                convert_line_join(LineJoin(dict.get::<Number>(LJ)?));
        }
        ML => context.stroke_props_mut().miter_limit = dict.get::<f32>(ML)?,
        CA if !context.is_shape_glyph => {
            context.paint_state_mut(PaintTarget::Stroke).alpha = dict.get::<f32>(CA)?;
        }
        CA_NS if !context.is_shape_glyph => {
            context.paint_state_mut(PaintTarget::Fill).alpha = dict.get::<f32>(CA_NS)?;
        }
        TR | TR2 if !context.is_uncolored => {
            let function = match dict
                .get::<Object<'_>>(TR2)
                .or_else(|| dict.get::<Object<'_>>(TR))?
            {
                Object::Array(array) => {
                    let mut iter = array.iter::<Object<'_>>();
                    let functions = [
                        TransferFunction::new(Function::new(&iter.next()?)?),
                        TransferFunction::new(Function::new(&iter.next()?)?),
                        TransferFunction::new(Function::new(&iter.next()?)?),
                        TransferFunction::new(Function::new(&iter.next()?)?),
                    ];

                    Some(ActiveTransferFunction::Four(functions))
                }
                // Only `Identity` and `Default` are valid, which both just reset it.
                Object::Name(_) => None,
                o => Some(ActiveTransferFunction::Single(TransferFunction::new(
                    Function::new(&o)?,
                ))),
            };

            context.compositing_mut().transfer_function = function;
        }
        SMASK => {
            if let Some(name) = dict.get::<Name<'_>>(SMASK) {
                if name.deref() == b"None" {
                    context.compositing_mut().soft_mask = None;
                }
            } else {
                context.compositing_mut().soft_mask = dict
                    .get::<Dict<'_>>(SMASK)
                    .and_then(|d| SoftMask::new(&d, context, parent_resources.clone()));
            }
        }
        BM => {
            let blend_mode = match dict.get::<Object<'_>>(BM) {
                Some(Object::Name(name)) => convert_blend_mode(&name),
                Some(Object::Array(array)) => array
                    .iter::<Name<'_>>()
                    .find_map(|n| convert_blend_mode(&n)),
                _ => None,
            };

            context.compositing_mut().blend_mode = blend_mode.unwrap_or_default();
        }
        FONT => {
            let arr = dict.get::<Array<'_>>(FONT)?;
            let mut iter = arr.iter::<Object<'_>>();
            let font_dict = iter.next()?.into_dict()?;
            let size = iter.next()?.into_number()?.as_f32();

            let font = context.resolve_font(&font_dict);
            context.text_state_mut().font_size = size;
            context.text_state_mut().font = font;
        }
        D => {
            let arr = dict.get::<Array<'_>>(D)?;
            let mut iter = arr.iter::<Object<'_>>();
            let dash_array = iter.next()?.into_array()?;
            let dash_phase = iter.next()?.into_number()?.as_f32();

            context.stroke_props_mut().dash_offset = dash_phase;
            context.stroke_props_mut().dash_array = convert_dash_array(&dash_array);
        }
        _ => {}
    }

    Some(())
}

fn convert_blend_mode(name: &[u8]) -> Option<BlendMode> {
    let bm = match name {
        b"Normal" => BlendMode::Normal,
        b"Multiply" => BlendMode::Multiply,
        b"Screen" => BlendMode::Screen,
        b"Overlay" => BlendMode::Overlay,
        b"Darken" => BlendMode::Darken,
        b"Lighten" => BlendMode::Lighten,
        b"ColorDodge" => BlendMode::ColorDodge,
        b"ColorBurn" => BlendMode::ColorBurn,
        b"HardLight" => BlendMode::HardLight,
        b"SoftLight" => BlendMode::SoftLight,
        b"Difference" => BlendMode::Difference,
        b"Exclusion" => BlendMode::Exclusion,
        b"Hue" => BlendMode::Hue,
        b"Saturation" => BlendMode::Saturation,
        b"Color" => BlendMode::Color,
        b"Luminosity" => BlendMode::Luminosity,
        _ => return None,
    };

    Some(bm)
}
