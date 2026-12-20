mod decode;
mod form;
mod image;
pub(crate) mod soft_mask;

pub use form::{Form, Group};
pub use image::Image;

use crate::context::Context;
use crate::device::Device;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::page::Resources;
use std::ops::Deref;

pub(crate) enum XObject<'a> {
    Form(Form<'a>),
    Image(Image<'a>),
}

impl<'a> XObject<'a> {
    pub(crate) fn new(
        stream: &Stream<'a>,
        context: &Context<'_>,
        resources: &Resources<'_>,
    ) -> Option<Self> {
        let dict = stream.dict();
        match dict.get::<Name<'_>>(SUBTYPE)?.deref() {
            IMAGE => Some(Self::Image(Image::new(stream, context, resources)?)),
            FORM => Some(Self::Form(Form::new(stream)?)),
            _ => None,
        }
    }

    pub(crate) fn draw(
        &self,
        resources: &Resources<'a>,
        context: &mut Context<'a>,
        device: &mut impl Device<'a>,
    ) {
        match self {
            Self::Form(form) => form.draw(resources, context, device),
            Self::Image(image) => image.draw(resources, context, device),
        }
    }
}

pub(crate) fn with_optional_content<'a>(
    dict: &Dict<'_>,
    context: &mut Context<'a>,
    draw: impl FnOnce(&mut Context<'a>),
) {
    let Some(oc_dict) = dict.get::<Dict<'_>>(OC) else {
        draw(context);
        return;
    };

    if let Some(oc_ref) = dict.get_ref(OC) {
        context.ocg_state.begin_ocg(&oc_dict, oc_ref.into());
    } else {
        context.ocg_state.begin_ocmd(&oc_dict);
    }

    draw(context);
    context.ocg_state.end_marked_content();
}
