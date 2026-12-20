use crate::InterpreterWarning;
use crate::context::Context;
use crate::device::{Content, Descend, Device};
use crate::util::RectExt;
use crate::x_object::Form;
use hayro_syntax::object::dict::keys::{AP, AS, N, RECT};
use hayro_syntax::object::{Dict, Name, Object, Rect, Stream};
use hayro_syntax::page::Resources;
use kurbo::Affine;

/// An annotation with an appearance stream.
pub struct Annotation<'a> {
    dict: Dict<'a>,
    appearance: Form<'a>,
}

impl<'a> Annotation<'a> {
    /// Return the annotation dictionary.
    pub fn raw(&self) -> &Dict<'a> {
        &self.dict
    }

    /// Return the appearance stream that is painted for the annotation.
    pub fn appearance(&self) -> &Form<'a> {
        &self.appearance
    }
}

pub(crate) fn interpret_annotation<'a>(
    annot: &Dict<'a>,
    resources: &Resources<'a>,
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
) {
    let Some(appearance) = appearance_stream(annot).and_then(|o| Form::new(&o)) else {
        if annot.get::<Dict<'_>>(AP).is_some() {
            (context.settings.warning_sink)(InterpreterWarning::UnresolvedAnnotationAppearance);
        }

        return;
    };

    let Some(rect) = annot.get::<Rect>(RECT) else {
        return;
    };

    let annotation = Annotation {
        dict: annot.clone(),
        appearance,
    };
    let content = Content::Annotation(&annotation);

    if device.begin_content(&content, &context.cx(resources)) == Descend::Skip {
        return;
    }

    let apx = &annotation.appearance;

    if apx.decoded().is_none() {
        (context.settings.warning_sink)(InterpreterWarning::UnresolvedAnnotationAppearance);
    }

    let annot_rect = rect.to_kurbo();
    let transformed_rect = apx.matrix().transform_rect_bbox(apx.bbox());

    let sx = annot_rect.width() / transformed_rect.width();
    let sy = annot_rect.height() / transformed_rect.height();
    let affine = Affine::new([
        sx,
        0.0,
        0.0,
        sy,
        annot_rect.x0 - sx * transformed_rect.x0,
        annot_rect.y0 - sy * transformed_rect.y0,
    ]);

    context.save_state();
    context.pre_concat_affine(affine);
    context.push_root_transform();

    apx.draw(resources, context, device);

    context.pop_root_transform();
    context.restore_state(resources, device);

    device.end_content(&context.cx(resources));
}

fn appearance_stream<'a>(annot: &Dict<'a>) -> Option<Stream<'a>> {
    match annot.get::<Dict<'_>>(AP)?.get::<Object<'_>>(N)? {
        Object::Stream(stream) => Some(stream),
        Object::Dict(states) => annot
            .get::<Name<'_>>(AS)
            .and_then(|state| states.get::<Stream<'_>>(state))
            .or_else(|| states.get::<Stream<'_>>(b"Off")),
        _ => None,
    }
}
