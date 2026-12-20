use crate::cache::{Cache, CacheKey};
use crate::color::ColorSpace;
use crate::convert::convert_transform;
use crate::device::{ClipPath, Cx, Device};
use crate::font::{FontCache, PositionedGlyph, StandardFont};
use crate::interpret::path::CurrentPath;
use crate::interpret::stack::StateStack;
use crate::interpret::state::{
    CompositingState, PaintState, PaintTarget, State, TextState, TextStateFont,
};
use crate::ocg::{OcgConfig, OcgState};
use crate::{InterpreterSettings, InterpreterWarning, StrokeProps};
use hayro_syntax::content::ops::Transform;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::page::Resources;
use hayro_syntax::xref::XRef;
use kurbo::Affine;
use std::sync::Arc;

/// A per-page interpretation context that borrows shared data from an [`InterpreterCache`].
pub struct Context<'a> {
    stack: StateStack<'a>,
    pub(crate) path: CurrentPath,
    root_transforms: Vec<Affine>,
    pub(crate) settings: InterpreterSettings,
    pub(crate) interpreter_cache: InterpreterCache<'a>,
    pub(crate) xref: &'a XRef,
    pub(crate) ocg_state: OcgState,
    nesting_depth: u32,
    pub(crate) is_uncolored: bool,
    pub(crate) is_shape_glyph: bool,
    pub(crate) glyph_scratch: Vec<PositionedGlyph>,
}

impl<'a> Context<'a> {
    /// Create a new context.
    pub fn new(
        cache: &InterpreterCache<'a>,
        xref: &'a XRef,
        settings: InterpreterSettings,
    ) -> Self {
        let ocg_config = xref
            .get::<Dict<'_>>(xref.root_id())
            .map(|catalog| OcgConfig::from_catalog(&catalog))
            .unwrap_or_default();

        let seed = NestedContext {
            cache: cache.clone(),
            settings,
            xref,
            ocg_config: Arc::new(ocg_config),
            depth: 0,
        };

        Self::from_seed(seed, State::default())
    }

    pub(crate) fn cx<'c>(&'c self, resources: &'c Resources<'a>) -> Cx<'c, 'a> {
        Cx {
            ctx: self,
            resources,
        }
    }

    pub(crate) fn nested(&self) -> NestedContext<'a> {
        NestedContext {
            cache: self.interpreter_cache.clone(),
            settings: self.settings.clone(),
            xref: self.xref,
            ocg_config: self.ocg_state.config().clone(),
            depth: self.nesting_depth.saturating_add(1),
        }
    }

    pub(crate) fn object_cache(&self) -> &Cache {
        &self.interpreter_cache.object_cache
    }

    pub(crate) fn save_state(&mut self) {
        self.stack.save();
    }

    pub(crate) fn push_clip(
        &mut self,
        clip: ClipPath,
        resources: &Resources<'a>,
        device: &mut impl Device<'a>,
    ) {
        device.push_clip(&clip, &self.cx(resources));
        self.stack.push_clip();
    }

    pub(crate) fn push_root_transform(&mut self) {
        // Patterns in shape glyphs are inherited, so they stay where they were set.
        let transform = if self.is_shape_glyph {
            self.root_transform()
        } else {
            self.ctm()
        };

        self.root_transforms.push(transform);
    }

    pub(crate) fn pop_root_transform(&mut self) {
        self.root_transforms.pop();
    }

    pub(crate) fn root_transform(&self) -> Affine {
        self.root_transforms
            .last()
            .copied()
            .unwrap_or(Affine::IDENTITY)
    }

    pub(crate) fn restore_state(
        &mut self,
        resources: &Resources<'a>,
        device: &mut impl Device<'a>,
    ) {
        let Some(target_clips) = self.stack.restore_target_clips() else {
            return;
        };

        while self.stack.num_clips() > target_clips {
            self.stack.pop_clip();
            device.pop_clip(&self.cx(resources));
        }

        self.stack.restore();
    }

    pub(crate) fn ctm(&self) -> Affine {
        *self.stack.ctm()
    }

    pub(crate) fn paint_state(&self, target: PaintTarget) -> &PaintState<'a> {
        match target {
            PaintTarget::Fill => self.stack.fill(),
            PaintTarget::Stroke => self.stack.stroke(),
        }
    }

    pub(crate) fn paint_state_mut(&mut self, target: PaintTarget) -> &mut PaintState<'a> {
        match target {
            PaintTarget::Fill => self.stack.fill_mut(),
            PaintTarget::Stroke => self.stack.stroke_mut(),
        }
    }

    pub(crate) fn stroke_props(&self) -> &StrokeProps {
        self.stack.stroke_props()
    }

    pub(crate) fn stroke_props_mut(&mut self) -> &mut StrokeProps {
        self.stack.stroke_props_mut()
    }

    pub(crate) fn text_state(&self) -> &TextState<'a> {
        self.stack.text()
    }

    pub(crate) fn text_state_mut(&mut self) -> &mut TextState<'a> {
        self.stack.text_mut()
    }

    pub(crate) fn compositing(&self) -> &CompositingState<'a> {
        self.stack.compositing()
    }

    pub(crate) fn compositing_mut(&mut self) -> &mut CompositingState<'a> {
        self.stack.compositing_mut()
    }

    pub(crate) fn snapshot(&self) -> State<'a> {
        self.stack.snapshot()
    }

    pub(crate) fn pre_concat_transform(&mut self, transform: Transform) {
        self.pre_concat_affine(convert_transform(transform));
    }

    pub(crate) fn pre_concat_affine(&mut self, transform: Affine) {
        *self.stack.ctm_mut() *= transform;
    }

    pub(crate) fn get_color_space(
        &self,
        resources: &Resources<'_>,
        name: &Name<'_>,
    ) -> Option<ColorSpace> {
        if let Some(color_space) = ColorSpace::new_from_name(name) {
            return Some(color_space);
        }

        let cs_object = resources.get_color_space(name)?;
        self.object_cache()
            .get_or_insert_with(cs_object.cache_key(), || {
                ColorSpace::new(cs_object.clone(), self.object_cache())
            })
    }

    pub(crate) fn num_clips(&self) -> usize {
        self.stack.num_clips()
    }

    pub(crate) fn num_states(&self) -> usize {
        self.stack.len()
    }

    pub(crate) fn begin_nested_interpretation(&mut self) -> bool {
        if self.nesting_depth >= MAX_NESTED_INTERPRETATION_DEPTH {
            return false;
        }

        self.nesting_depth += 1;

        true
    }

    pub(crate) fn end_nested_interpretation(&mut self) {
        self.nesting_depth = self.nesting_depth.saturating_sub(1);
    }

    pub(crate) fn fallback_font(&self) -> Option<TextStateFont<'a>> {
        self.interpreter_cache
            .font_cache
            .standard_font(StandardFont::Helvetica, &self.settings.font_resolver)
            .map(TextStateFont::Fallback)
    }

    pub(crate) fn resolve_font(&mut self, font_dict: &Dict<'a>) -> Option<TextStateFont<'a>> {
        let resolved = self.interpreter_cache.font_cache.font(
            font_dict,
            &self.settings.font_resolver,
            &self.settings.cmap_resolver,
        );

        if let Some(resolved) = resolved {
            Some(TextStateFont::Font(resolved))
        } else {
            (self.settings.warning_sink)(InterpreterWarning::UnsupportedFont);

            self.fallback_font()
        }
    }

    fn from_seed(seed: NestedContext<'a>, state: State<'a>) -> Self {
        let NestedContext {
            cache,
            settings,
            xref,
            ocg_config,
            depth,
        } = seed;

        Self {
            root_transforms: vec![state.ctm],
            stack: StateStack::new(state),
            settings,
            xref,
            path: CurrentPath::default(),
            interpreter_cache: cache,
            ocg_state: OcgState::new(ocg_config),
            nesting_depth: depth,
            is_uncolored: false,
            is_shape_glyph: false,
            glyph_scratch: Vec::new(),
        }
    }
}

/// A cache shared by interpreter invocations on the same document.
// TODO: Cache keys are only unique within a document (streams, for example, are keyed by
// their object identifier), so a cache shared across documents can mix up their objects.
#[derive(Clone)]
pub struct InterpreterCache<'a> {
    pub(crate) font_cache: FontCache<'a>,
    pub(crate) object_cache: Cache,
}

impl<'a> InterpreterCache<'a> {
    /// Create a new interpreter cache.
    pub fn new() -> Self {
        Self {
            font_cache: FontCache::new(),
            object_cache: Cache::new(),
        }
    }
}

impl<'a> Default for InterpreterCache<'a> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub(crate) struct NestedContext<'a> {
    cache: InterpreterCache<'a>,
    settings: InterpreterSettings,
    xref: &'a XRef,
    ocg_config: Arc<OcgConfig>,
    depth: u32,
}

impl<'a> NestedContext<'a> {
    pub(crate) fn context(&self, state: State<'a>) -> Option<Context<'a>> {
        if self.depth > MAX_NESTED_INTERPRETATION_DEPTH {
            return None;
        }

        Some(Context::from_seed(self.clone(), state))
    }

    pub(crate) fn shape_glyph_context(
        &self,
        state: State<'a>,
        root_transform: Affine,
    ) -> Option<Context<'a>> {
        let mut context = self.context(state)?;
        context.is_uncolored = true;
        context.is_shape_glyph = true;
        context.root_transforms = vec![root_transform];

        Some(context)
    }
}

const MAX_NESTED_INTERPRETATION_DEPTH: u32 = 50;
