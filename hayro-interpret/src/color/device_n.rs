use super::{
    ColorSpace, ColorSpaceType, InPlaceError, MAX_COLOR_SPACE_DEPTH, ToRgb, U8Lookup,
    convert_with_lookup, u8_to_f32,
};
use crate::cache::Cache;
use crate::function::{Function, MAX_COMPONENTS};
use hayro_syntax::object::array::ArrayIter;
use hayro_syntax::object::dict::names::NONE;
use hayro_syntax::object::{Array, Name, Object};
use rustc_hash::FxHashMap;
use std::ops::Deref;

#[derive(Debug, Clone)]
pub(crate) struct DeviceN {
    alternate_space: ColorSpace,
    pub(super) num_components: u8,
    tint_transform: Function,
    is_none: bool,
    lookup: U8Lookup<[u8; 3]>,
}

impl DeviceN {
    pub(super) fn new(mut iter: ArrayIter<'_>, cache: &Cache, depth: u8) -> Option<Self> {
        let names = iter
            .next_as::<Array<'_>>()?
            .iter::<Name<'_>>()
            .collect::<Vec<_>>();
        let num_components = u8::try_from(names.len()).ok()?;
        let all_none = names.iter().all(|n| n.deref() == NONE);
        let alternate_space = ColorSpace::new_nested(iter.next_as::<Object<'_>>()?, cache, depth)?;
        let tint_transform = Function::new(&iter.next_as::<Object<'_>>()?)?;

        if num_components == 0 || num_components as usize > MAX_COMPONENTS {
            return None;
        }

        Some(Self {
            alternate_space,
            num_components,
            tint_transform,
            is_none: all_none,
            lookup: U8Lookup::default(),
        })
    }

    pub(super) fn is_none(&self) -> bool {
        self.is_none
    }

    fn convert_batches(&self, input: Option<&[u8]>, output: &mut [u8]) -> Option<()> {
        let num_components = self.num_components as usize;
        let pixels = output.len() / 3;
        if !output.len().is_multiple_of(3)
            || input.is_some_and(|src| src.len() / num_components != pixels)
        {
            return None;
        }
        let mut stages = smallvec::SmallVec::<[&Self; 4]>::new();
        let mut widths = [0; 2];
        let mut stage = self;
        let terminal = loop {
            let mut alternate = &stage.alternate_space;
            while let ColorSpaceType::Pattern(base) = alternate.0.as_ref() {
                alternate = base;
            }
            let width = &mut widths[stages.len() % 2];
            *width = (*width).max(alternate.num_components() as usize);
            stages.push(stage);
            match alternate.0.as_ref() {
                ColorSpaceType::DeviceN(next) if next.num_components > 1 => {
                    if stages.len() == MAX_COLOR_SPACE_DEPTH as usize {
                        return None;
                    }
                    stage = next;
                }
                _ => break alternate,
            }
        };
        if pixels == 0 {
            return terminal.convert(&[], output);
        }

        // Lookup initialization can itself run a batch conversion.
        terminal.prepare_lookup()?;
        let [mut first, mut second] =
            widths.map(|n| Vec::with_capacity(pixels.min(BATCH_PIXELS) * n));
        let mut cache = TintCache::default();
        let mut batches = input.map(|src| src.chunks(BATCH_PIXELS * num_components));
        for dst in output.chunks_mut(BATCH_PIXELS * 3) {
            let src = match &mut batches {
                Some(batches) => batches.next()?,
                None => &*dst,
            };
            let (mut current, mut next) = (&mut first, &mut second);
            self.evaluate(src, current, 0, &mut cache);
            for (index, stage) in stages.iter().enumerate().skip(1) {
                stage.evaluate(current, next, index, &mut cache);
                std::mem::swap(&mut current, &mut next);
            }
            terminal.convert(current, dst)?;
        }
        Some(())
    }

    fn evaluate(&self, input: &[u8], output: &mut Vec<u8>, stage: usize, cache: &mut TintCache) {
        let num_components = self.num_components as usize;
        let num_encoded = self.alternate_space.num_components() as usize;
        let mut components = [0.0; MAX_COMPONENTS];
        let components = &mut components[..num_components];
        let mut values = [0.0; MAX_COMPONENTS];
        let values = &mut values[..self.tint_transform.num_outputs()];
        let mut evaluate_pixel = |pixel: &[u8]| {
            for (component, value) in components.iter_mut().zip(pixel) {
                *component = u8_to_f32(*value);
            }

            if self.tint_transform.eval(components, values).is_some() {
                self.alternate_space.encode_values(values)
            } else {
                self.alternate_space
                    .encode_values(&self.alternate_space.initial_color())
            }
        };
        let TintCache { cached, offsets } = cache;
        let mut previous = None;
        output.clear();
        let pixels = input.chunks_exact(num_components);
        if num_components == 1
            || num_components > 8
            || (input.len() == num_components && offsets.is_empty())
        {
            for pixel in pixels {
                output.extend(evaluate_pixel(pixel));
            }
            return;
        }

        for pixel in pixels {
            let key = pixel
                .iter()
                .fold(0_u64, |key, value| (key << 8) | u64::from(*value));

            let offset = match previous {
                Some((previous_key, offset)) if previous_key == key => Some(offset),
                _ => match offsets.get(&(stage, key)) {
                    Some(&offset) => Some(offset),
                    None if offsets.len() < MAX_CACHED_COLORS => {
                        let offset = cached.len();
                        cached.extend(evaluate_pixel(pixel));
                        offsets.insert((stage, key), offset);

                        Some(offset)
                    }
                    None => None,
                },
            };

            match offset {
                Some(offset) => {
                    output.extend_from_slice(&cached[offset..offset + num_encoded]);
                    previous = Some((key, offset));
                }
                None => output.extend(evaluate_pixel(pixel)),
            }
        }
    }

    pub(super) fn u8_lookup(&self) -> Option<&[[u8; 3]; 256]> {
        self.lookup
            .get_or_init(|input, output| self.convert_batches(Some(input), output))
    }
}

impl ToRgb for DeviceN {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        if self.num_components == 1 {
            convert_with_lookup(self.u8_lookup()?, input, output);

            Some(())
        } else {
            self.convert_batches(Some(input), output)
        }
    }

    fn convert_in_place(&self, input: &mut [u8]) -> Result<(), InPlaceError> {
        if self.num_components != 3 {
            return Err(InPlaceError::Unsupported);
        }

        self.convert_batches(None, input)
            .ok_or(InPlaceError::Failed)
    }
}

#[derive(Default)]
struct TintCache {
    cached: Vec<u8>,
    offsets: FxHashMap<(usize, u64), usize>,
}

const BATCH_PIXELS: usize = 4096;
const MAX_CACHED_COLORS: usize = 1 << 18;

#[cfg(test)]
mod tests {
    use super::*;
    use hayro_syntax::object::FromBytes;

    #[test]
    fn alternate_samples_cross_batch_boundaries() {
        let space = |num_components, alternate_space, function| DeviceN {
            num_components,
            alternate_space,
            tint_transform: Function::new(&Object::from_bytes(function).unwrap()).unwrap(),
            is_none: false,
            lookup: U8Lookup::default(),
        };
        let cmyk = space(
            2,
            ColorSpace::device_cmyk(),
            b"<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length 7 >>
stream
{ 0 0 }
endstream",
        );
        let rgb = space(
            3,
            ColorSpace::device_rgb(),
            b"<< /FunctionType 4 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1] /Length 12 >>
stream
{ 3 1 roll }
endstream",
        );

        let pixels = BATCH_PIXELS + 17;
        let mut input: Vec<_> = (0..pixels * 2).map(|i| (i % 251) as u8).collect();
        input[pixels * 2 - 2..].copy_from_slice(&[252, 253]);
        let samples: Vec<_> = input
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[c, m]| [c, m, 0, 0])
            .collect();
        let mut expected = vec![0; pixels * 3];
        cmyk.alternate_space
            .convert(&samples, &mut expected)
            .unwrap();
        let mut output = vec![0; pixels * 3];
        cmyk.convert(&input, &mut output).unwrap();
        assert_eq!(output, expected);

        for pixel in expected.as_chunks_mut::<3>().0 {
            pixel.rotate_right(1);
        }
        let direct = ColorSpace(std::sync::Arc::new(ColorSpaceType::DeviceN(rgb.clone())));
        let pattern = ColorSpace(std::sync::Arc::new(ColorSpaceType::Pattern(direct.clone())));
        for alternate in [direct, pattern] {
            let nested = space(
                3,
                alternate,
                b"<< /FunctionType 4 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1] /Length 3 >>
stream
{ }
endstream",
            );
            let mut nested_output = vec![0; output.len()];
            nested.convert(&output, &mut nested_output).unwrap();
            assert_eq!(nested_output, expected);
            let mut in_place = output.clone();
            nested.convert_in_place(&mut in_place).unwrap();
            assert_eq!(in_place, expected);
        }

        rgb.convert_in_place(&mut output).unwrap();
        assert_eq!(output, expected);
    }

    #[test]
    fn cold_lookup_after_wide_batches() {
        let mut space = ColorSpace::device_rgb();
        for (inputs, code) in [
            (1, "dup dup".to_string()),
            (32, "pop ".repeat(31)),
            (32, String::new()),
            (3, "dup ".repeat(29)),
        ] {
            let domain = "0 1 ".repeat(inputs);
            let range = "0 1 ".repeat(space.num_components() as usize);
            let function = format!(
                "<< /FunctionType 4 /Domain [{domain}] /Range [{range}] /Length {} >> stream\n{{ {code} }}\nendstream",
                code.len() + 4
            );
            space = ColorSpace(std::sync::Arc::new(ColorSpaceType::DeviceN(DeviceN {
                num_components: inputs as u8,
                alternate_space: space,
                tint_transform: Function::new(&Object::from_bytes(function.as_bytes()).unwrap())
                    .unwrap(),
                is_none: false,
                lookup: U8Lookup::default(),
            })));
        }
        let input = [73, 51, 42].repeat(BATCH_PIXELS);
        let mut cold = vec![0; input.len()];
        space.convert(&input, &mut cold).unwrap();
        let mut warm = vec![0; input.len()];
        space.convert(&input, &mut warm).unwrap();
        assert_eq!(cold, warm);
        assert!(cold.iter().all(|&value| value == 73));
    }
}
