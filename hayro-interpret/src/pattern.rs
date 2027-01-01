//! PDF patterns.

use crate::cache::Cache;
use crate::color::{Color, ColorSpace};
use crate::context::{Context, NestedContext};
use crate::device::Device;
use crate::function::ActiveTransferFunction;
use crate::interpret::state::{PaintState, State};
use crate::shading::Shading;
use crate::util::{Float32Ext, RectExt, hash128};
use crate::{CacheKey, ClipPath, FillRule, interpret};
use hayro_syntax::content::TypedIter;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::{
    BBOX, MATRIX, PAINT_TYPE, RESOURCES, SHADING, X_STEP, Y_STEP,
};
use hayro_syntax::object::{Object, dict_or_stream};
use hayro_syntax::page::Resources;
use kurbo::{Affine, Rect, Shape};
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
        let mut pattern = match object {
            Object::Dict(dict) => Self::Shading(ShadingPattern::new(
                &dict,
                &ctx.interpreter_cache.object_cache,
            )?),
            Object::Stream(stream) => {
                Self::Tiling(Box::new(TilingPattern::new(stream, ctx, paint)?))
            }
            _ => return None,
        };
        pattern.pre_concat_transform(ctx.root_transform());

        Some(pattern)
    }

    pub(crate) fn pre_concat_transform(&mut self, transform: Affine) {
        match self {
            Self::Shading(p) => {
                p.matrix = transform * p.matrix;
                let transformed_clip_path = p.shading.clip_path.clone().map(|r| p.matrix * r);
                Arc::make_mut(&mut p.shading).clip_path = transformed_clip_path;
            }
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
    /// The underlying shading of the pattern.
    pub shading: Arc<Shading>,
    /// A transformation matrix to apply prior to rendering.
    pub matrix: Affine,
    /// An additional opacity to apply to the shading pattern.
    pub opacity: f32,
    /// An optional transfer function to apply to the shading's output colors.
    pub transfer_function: Option<ActiveTransferFunction>,
}

impl ShadingPattern {
    fn new(dict: &Dict<'_>, cache: &Cache) -> Option<Self> {
        let shading = dict.get::<Object<'_>>(SHADING).and_then(|o| {
            let (dict, stream) = dict_or_stream(&o)?;

            Shading::new(dict, stream, cache)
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
    /// The bbox of the tiling pattern.
    pub bbox: Rect,
    /// The step in the x direction.
    pub x_step: f32,
    /// The step in the y direction.
    pub y_step: f32,
    /// A transformation to apply prior to rendering.
    pub matrix: Affine,
    /// An additional opacity to apply to the pattern cell as a whole.
    pub opacity: f32,
    stream: Stream<'a>,
    stencil_color: Option<Color>,
    resources: Resources<'a>,
    nested: NestedContext<'a>,
}

impl<'a> TilingPattern<'a> {
    /// Interpret the contents of the pattern into the given device.
    pub fn interpret(&self, device: &mut impl Device<'a>, initial_transform: Affine) -> Option<()> {
        let mut state = State::new(initial_transform);

        if let Some(color) = &self.stencil_color {
            state.fill = PaintState::from_color(color);
            state.stroke = state.fill.clone();
        }

        let bbox = initial_transform.transform_rect_bbox(self.bbox);
        let mut context = self.nested.context(state, bbox);

        if !context.begin_nested_interpretation(self.stream.obj_id()) {
            return None;
        }

        context.is_uncolored = self.stencil_color.is_some();

        let decoded = self.stream.decoded_data().ok()?;
        let iter = TypedIter::with_xref(decoded.as_ref(), context.xref);

        let clip_path = ClipPath {
            path: (initial_transform * self.bbox.to_path(0.1)).into(),
            fill: FillRule::NonZero,
        };
        device.push_clip_path(&clip_path);

        interpret(iter, &self.resources, &mut context, device);
        device.pop_clip();

        Some(())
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
