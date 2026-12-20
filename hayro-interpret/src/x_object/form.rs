use super::with_optional_content;
use crate::BlendMode;
use crate::context::Context;
use crate::device::{Content, Descend, Device};
use crate::interpret;
use crate::interpret::state::PaintTarget;
use hayro_syntax::content::TypedIter;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::page::Resources;
use kurbo::{Affine, Rect};
use std::borrow::Cow;
use std::cell::OnceCell;

/// A form `XObject`.
pub struct Form<'a> {
    stream: Stream<'a>,
    decoded: OnceCell<Option<Cow<'a, [u8]>>>,
    matrix: Affine,
    bbox: Rect,
    group: Option<Group<'a>>,
    pub(crate) resources: Option<Resources<'a>>,
}

impl<'a> Form<'a> {
    /// Return the form stream.
    pub fn raw(&self) -> &Stream<'a> {
        &self.stream
    }

    /// Return the bounding box of the form in form space.
    pub fn bbox(&self) -> Rect {
        self.bbox
    }

    /// Return the transform from form space to the user space the form is painted in.
    pub fn matrix(&self) -> Affine {
        self.matrix
    }

    /// Return the transparency group of the form, if it is one.
    pub fn group(&self) -> Option<&Group<'a>> {
        self.group.as_ref()
    }

    pub(crate) fn new(stream: &Stream<'a>) -> Option<Self> {
        let dict = stream.dict();

        let resources = dict.get(RESOURCES).map(Resources::new);

        let matrix = dict
            .get::<[f64; 6]>(MATRIX)
            .map(Affine::new)
            .unwrap_or_default();
        let [x0, y0, x1, y1] = dict.get::<[f32; 4]>(BBOX)?;
        let bbox = Rect::new(x0 as f64, y0 as f64, x1 as f64, y1 as f64);
        let group = dict.get::<Dict<'_>>(GROUP).map(|dict| {
            let flag = |key| dict.get::<bool>(key).unwrap_or(false);

            Group {
                isolated: flag(I),
                knockout: flag(K),
                dict,
            }
        });

        Some(Self {
            stream: stream.clone(),
            decoded: OnceCell::new(),
            matrix,
            group,
            bbox,
            resources,
        })
    }

    pub(crate) fn decoded(&self) -> Option<&[u8]> {
        self.decoded
            .get_or_init(|| self.stream.decoded_data().ok())
            .as_deref()
    }

    pub(crate) fn draw(
        &self,
        resources: &Resources<'a>,
        context: &mut Context<'a>,
        device: &mut impl Device<'a>,
    ) {
        if !context.begin_nested_interpretation() {
            return;
        }

        with_optional_content(self.stream.dict(), context, |context| {
            self.draw_inner(resources, context, device);
        });

        context.end_nested_interpretation();
    }

    fn draw_inner(
        &self,
        resources: &Resources<'a>,
        context: &mut Context<'a>,
        device: &mut impl Device<'a>,
    ) {
        let resources = self.resources.as_ref().unwrap_or(resources);

        context.save_state();
        context.pre_concat_affine(self.matrix);
        context.push_root_transform();

        if device.begin_content(&Content::Form(self), &context.cx(resources)) == Descend::Yes {
            context.path.clear();

            if self.group.is_some() {
                context.compositing_mut().soft_mask = None;
                context.compositing_mut().blend_mode = BlendMode::default();

                if !context.is_shape_glyph {
                    context.paint_state_mut(PaintTarget::Fill).alpha = 1.0;
                    context.paint_state_mut(PaintTarget::Stroke).alpha = 1.0;
                }
            }

            if let Some(decoded) = self.decoded() {
                interpret(TypedIter::new(decoded), resources, context, device);
            }

            device.end_content(&context.cx(resources));
        }

        context.pop_root_transform();
        context.restore_state(resources, device);
    }
}

/// The transparency group attributes of a form `XObject`.
pub struct Group<'a> {
    dict: Dict<'a>,
    isolated: bool,
    knockout: bool,
}

impl<'a> Group<'a> {
    /// Return the group attributes dictionary.
    pub fn raw(&self) -> &Dict<'a> {
        &self.dict
    }

    /// Whether the group is isolated.
    pub fn isolated(&self) -> bool {
        self.isolated
    }

    /// Whether the group is a knockout group.
    pub fn knockout(&self) -> bool {
        self.knockout
    }
}
