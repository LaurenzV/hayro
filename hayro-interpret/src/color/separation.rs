use super::{ColorSpace, ToRgb, U8Lookup, convert_with_lookup, u8_to_f32};
use crate::cache::Cache;
use crate::function::{Function, MAX_COMPONENTS};
use hayro_syntax::object::array::ArrayIter;
use hayro_syntax::object::dict::names::NONE;
use hayro_syntax::object::{Name, Object};
use std::ops::Deref;

#[derive(Debug, Clone)]
pub(crate) struct Separation {
    alternate_space: ColorSpace,
    tint_transform: Function,
    is_none_separation: bool,
    lookup: U8Lookup<[u8; 3]>,
}

impl Separation {
    pub(super) fn new(mut iter: ArrayIter<'_>, cache: &Cache, depth: u8) -> Option<Self> {
        let name = iter.next_as::<Name<'_>>()?;
        let alternate_space = ColorSpace::new_nested(iter.next_as::<Object<'_>>()?, cache, depth)?;
        let tint_transform = Function::new(&iter.next_as::<Object<'_>>()?)?;
        // `All` is deliberately not special-cased, matching other viewers.
        let is_none_separation = name.deref() == NONE;

        Some(Self {
            alternate_space,
            tint_transform,
            is_none_separation,
            lookup: U8Lookup::default(),
        })
    }

    pub(super) fn is_none(&self) -> bool {
        self.is_none_separation
    }

    fn convert_inner(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        let mut values = [0.0; MAX_COMPONENTS];
        let values = &mut values[..self.tint_transform.num_outputs()];
        let mut evaluated = Vec::with_capacity(input.len() * values.len());

        for n in input {
            if self.tint_transform.eval(&[u8_to_f32(*n)], values).is_some() {
                evaluated.extend(self.alternate_space.encode_values(values));
            } else {
                evaluated.extend(
                    self.alternate_space
                        .encode_values(&self.alternate_space.initial_color()),
                );
            }
        }

        self.alternate_space.convert(&evaluated, output)
    }

    pub(super) fn u8_lookup(&self) -> Option<&[[u8; 3]; 256]> {
        self.lookup
            .get_or_init(|input, output| self.convert_inner(input, output))
    }
}

impl ToRgb for Separation {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        convert_with_lookup(self.u8_lookup()?, input, output);

        Some(())
    }
}
