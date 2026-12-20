//! PDF patterns.

use crate::cache::Cache;
use crate::color::{Color, ColorSpace};
use crate::context::{Context, NestedContext};
use crate::device::{Content, Descend, Device};
use crate::function::ActiveTransferFunction;
use crate::interpret::state::{PaintState, State};
use crate::shading::ShadingData;
use crate::util::{Float32Ext, RectExt, hash128};
use crate::{CacheKey, interpret};
use hayro_syntax::content::TypedIter;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::{
    BBOX, MATRIX, PAINT_TYPE, RESOURCES, SHADING, X_STEP, Y_STEP,
};
use hayro_syntax::object::{Object, dict_or_stream};
use hayro_syntax::page::Resources;
use kurbo::{Affine, BezPath, Rect};
use std::fmt::{Debug, Formatter};
use std::sync::Arc;

/// A PDF pattern.
#[derive(Debug, Clone)]
pub enum Pattern<'a> {
    /// A shading pattern.
    Shading(ShadingPattern),
    /// A tiling pattern.
    Tiling(Box<TilingPattern<'a>>),
}

impl<'a> Pattern<'a> {
    pub(crate) fn new(
        object: Object<'a>,
        ctx: &Context<'a>,
        paint: &PaintState<'a>,
    ) -> Option<Self> {
        match object {
            Object::Dict(dict) => Some(Self::Shading(ShadingPattern::new(
                &dict,
                ctx.object_cache(),
            )?)),
            Object::Stream(stream) => Some(Self::Tiling(Box::new(TilingPattern::new(
                stream, ctx, paint,
            )?))),
            _ => None,
        }
    }

    pub(crate) fn pre_concat_transform(&mut self, transform: Affine) {
        match self {
            Self::Shading(p) => p.matrix = transform * p.matrix,
            Self::Tiling(p) => p.matrix = transform * p.matrix,
        }
    }

    pub(crate) fn set_opacity(&mut self, opacity: f32) {
        match self {
            Self::Shading(p) => p.opacity = opacity,
            Self::Tiling(p) => p.opacity = opacity,
        }
    }

    pub(crate) fn set_transfer_function(&mut self, tf: ActiveTransferFunction) {
        if let Self::Shading(p) = self {
            p.transfer_function = Some(tf);
        }
    }
}

impl CacheKey for Pattern<'_> {
    fn cache_key(&self) -> u128 {
        match self {
            Self::Shading(p) => p.cache_key(),
            Self::Tiling(p) => p.cache_key(),
        }
    }
}

/// A shading pattern.
#[derive(Clone, Debug)]
pub struct ShadingPattern {
    pub(crate) shading: Arc<ShadingData>,
    pub(crate) matrix: Affine,
    pub(crate) opacity: f32,
    pub(crate) transfer_function: Option<ActiveTransferFunction>,
}

impl ShadingPattern {
    /// Return the shading of the pattern.
    pub fn shading(&self) -> &ShadingData {
        &self.shading
    }

    /// Return the transform from shading space to the target space of the pattern.
    pub fn matrix(&self) -> Affine {
        self.matrix
    }

    /// Return the opacity to apply to the colours of the shading.
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Return the transfer function to apply to the colours of the shading.
    pub fn transfer_function(&self) -> Option<&ActiveTransferFunction> {
        self.transfer_function.as_ref()
    }

    /// Return the clip path of the shading in the target space of the pattern.
    pub fn clip_path(&self) -> Option<BezPath> {
        self.shading
            .clip_path
            .clone()
            .map(|path| self.matrix * path)
    }

    pub(crate) fn from_shading(
        shading: ShadingData,
        transfer_function: Option<ActiveTransferFunction>,
    ) -> Self {
        Self {
            shading: Arc::new(shading),
            matrix: Affine::IDENTITY,
            opacity: 1.0,
            transfer_function,
        }
    }

    fn new(dict: &Dict<'_>, cache: &Cache) -> Option<Self> {
        let shading = dict.get::<Object<'_>>(SHADING).and_then(|o| {
            let (dict, stream) = dict_or_stream(&o)?;

            ShadingData::new(dict, stream, cache)
        })?;
        let matrix = dict
            .get::<[f64; 6]>(MATRIX)
            .map(Affine::new)
            .unwrap_or_default();

        Some(Self {
            shading: Arc::new(shading),
            opacity: 1.0,
            matrix,
            transfer_function: None,
        })
    }
}

impl CacheKey for ShadingPattern {
    fn cache_key(&self) -> u128 {
        hash128(&(
            self.shading.cache_key(),
            self.shading.background.is_some(),
            self.transfer_function.as_ref().map(CacheKey::cache_key),
            self.matrix.cache_key(),
            self.opacity.to_bits(),
        ))
    }
}

/// A tiling pattern.
#[derive(Clone)]
pub struct TilingPattern<'a> {
    cache_key: u128,
    bbox: Rect,
    x_step: f32,
    y_step: f32,
    matrix: Affine,
    opacity: f32,
    stream: Stream<'a>,
    stencil_color: Option<Color>,
    resources: Resources<'a>,
    nested: NestedContext<'a>,
}

impl<'a> TilingPattern<'a> {
    /// Interpret the pattern cell in pattern space.
    pub fn interpret(&self, device: &mut impl Device<'a>) {
        let mut state = State::default();

        if let Some(color) = &self.stencil_color {
            state.fill = PaintState::from_color(color);
            state.stroke = state.fill.clone();
        }

        let Some(mut context) = self.nested.context(state) else {
            return;
        };
        context.is_uncolored = self.stencil_color.is_some();

        let cx = context.cx(&self.resources);
        if device.begin_content(&Content::TilingPattern(self), &cx) == Descend::Yes {
            if let Ok(decoded) = self.stream.decoded_data() {
                interpret(
                    TypedIter::new(decoded.as_ref()),
                    &self.resources,
                    &mut context,
                    device,
                );
            }

            device.end_content(&context.cx(&self.resources));
        }
    }

    /// Return the stream of the pattern.
    pub fn raw(&self) -> &Stream<'a> {
        &self.stream
    }

    /// Return the bounding box of the pattern cell in pattern space.
    pub fn bbox(&self) -> Rect {
        self.bbox
    }

    /// Return the horizontal spacing between pattern cells.
    pub fn x_step(&self) -> f32 {
        self.x_step
    }

    /// Return the vertical spacing between pattern cells.
    pub fn y_step(&self) -> f32 {
        self.y_step
    }

    /// Return the transform from pattern space to the target space of the pattern.
    pub fn matrix(&self) -> Affine {
        self.matrix
    }

    /// Return the opacity to apply to the pattern cell as a whole.
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Whether the pattern cell specifies its own colours.
    pub fn is_colored(&self) -> bool {
        self.stencil_color.is_none()
    }

    fn new(stream: Stream<'a>, ctx: &Context<'a>, paint: &PaintState<'a>) -> Option<Self> {
        let cache_key = stream.cache_key();
        let dict = stream.dict();

        let bbox = dict.get::<hayro_syntax::object::Rect>(BBOX)?.to_kurbo();
        let x_step = dict.get::<f32>(X_STEP)?;
        let y_step = dict.get::<f32>(Y_STEP)?;

        if x_step.is_nearly_zero() || y_step.is_nearly_zero() || bbox.is_zero_area() {
            return None;
        }

        let is_color = dict.get::<u8>(PAINT_TYPE)? == 1;
        let matrix = dict
            .get::<[f64; 6]>(MATRIX)
            .map(Affine::new)
            .unwrap_or_default();

        let stencil_color = (!is_color).then(|| {
            let cs = paint
                .color_space
                .pattern_cs()
                .unwrap_or_else(ColorSpace::device_gray);
            Color::new(cs, paint.color.clone(), 1.0)
        });
        let resources = Resources::new(dict.get(RESOURCES).unwrap_or_default());

        Some(Self {
            cache_key,
            bbox,
            x_step,
            y_step,
            matrix,
            opacity: 1.0,
            stencil_color,
            stream,
            resources,
            nested: ctx.nested(),
        })
    }
}

impl Debug for TilingPattern<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str("TilingPattern")
    }
}

impl CacheKey for TilingPattern<'_> {
    fn cache_key(&self) -> u128 {
        let color = self.stencil_color.as_ref().map(|c| c.to_rgba().to_rgba8());
        hash128(&(
            self.cache_key,
            self.matrix.cache_key(),
            self.opacity.to_bits(),
            color,
        ))
    }
}
