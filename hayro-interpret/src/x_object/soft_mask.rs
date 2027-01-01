use super::form::FormXObject;
use crate::CacheKey;
use crate::color::{Color, ColorSpace};
use crate::context::{Context, NestedContext};
use crate::device::Device;
use crate::function::{Function, TransferFunction};
use crate::interpret::state::State;
use crate::util::hash128;
use hayro_syntax::object::Name;
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::dict::names::*;
use hayro_syntax::object::{Array, Dict, Object};
use hayro_syntax::page::Resources;
use kurbo::Affine;
use smallvec::smallvec;
use std::fmt::Debug;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::rc::Rc;

/// A soft mask.
#[derive(Clone, Hash)]
pub struct SoftMask<'a>(Rc<Repr<'a>>);

impl<'a> SoftMask<'a> {
    /// Interpret the contents of the mask into the given device.
    pub fn interpret(&self, device: &mut impl Device<'a>) {
        let mut ctx = self
            .0
            .nested
            .context(State::new(self.0.root_transform), self.0.bbox);

        self.0
            .group
            .draw(&self.0.parent_resources, &mut ctx, device);
    }

    /// Return the underlying mask type.
    pub fn mask_type(&self) -> MaskType {
        self.0.mask_type
    }

    /// The background color against which the mask should be composited.
    pub fn background_color(&self) -> Color {
        self.0.background.clone()
    }

    /// Return the transfer function that should be used for the mask.
    pub fn transfer_function(&self) -> Option<&TransferFunction> {
        self.0.transfer_function.as_ref()
    }

    pub(crate) fn new(
        dict: &Dict<'a>,
        context: &Context<'a>,
        parent_resources: Resources<'a>,
    ) -> Option<Self> {
        let group = FormXObject::new(dict.get::<Stream<'_>>(G)?)?;
        let transfer_function = dict
            .get::<Object<'_>>(TR)
            .and_then(|o| Function::new(&o))
            .map(TransferFunction::new);
        let (mask_type, background) = match dict.get::<Name<'_>>(S)?.deref() {
            LUMINOSITY => {
                let cs = ColorSpace::new(
                    group
                        .stream
                        .dict()
                        .get::<Dict<'_>>(GROUP)?
                        .get::<Object<'_>>(CS)?,
                    &context.interpreter_cache.object_cache,
                )?;
                let color = dict
                    .get::<Array<'_>>(BC)
                    .map(|a| Color::new(cs, a.iter::<f32>().collect(), 1.0))
                    .unwrap_or(Color::new(ColorSpace::device_gray(), smallvec![0.0], 1.0));

                (MaskType::Luminosity, color)
            }
            ALPHA => (
                MaskType::Alpha,
                // Background color attribute should only be used with luminosity masks.
                Color::new(ColorSpace::device_gray(), smallvec![0.0], 1.0),
            ),
            _ => return None,
        };
        let parent_resources_key = group
            .resources
            .is_none()
            .then(|| parent_resources.cache_key());

        Some(Self(Rc::new(Repr {
            dict_key: dict.cache_key(),
            parent_resources_key,
            group,
            mask_type,
            root_transform: context.ctm(),
            transfer_function,
            bbox: context.bbox(),
            background,
            parent_resources,
            nested: context.nested(),
        })))
    }
}

impl Debug for SoftMask<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SoftMask({:032x})", self.0.dict_key)
    }
}

impl PartialEq for SoftMask<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cache_key() == other.cache_key()
    }
}

impl Eq for SoftMask<'_> {}

impl CacheKey for SoftMask<'_> {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}

/// The type of a soft mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskType {
    /// A luminosity mask.
    Luminosity,
    /// An alpha mask.
    Alpha,
}

struct Repr<'a> {
    dict_key: u128,
    parent_resources_key: Option<u128>,
    group: FormXObject<'a>,
    mask_type: MaskType,
    parent_resources: Resources<'a>,
    root_transform: Affine,
    bbox: kurbo::Rect,
    transfer_function: Option<TransferFunction>,
    background: Color,
    nested: NestedContext<'a>,
}

impl Hash for Repr<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.dict_key.hash(state);
        self.parent_resources_key.hash(state);
        self.root_transform.cache_key().hash(state);
        self.bbox.cache_key().hash(state);
    }
}
