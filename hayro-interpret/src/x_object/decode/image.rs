use super::mask::decode_mask;
use super::{DecodeContext, decode_context, decode_u8_samples, fix_image_length, unpack_samples};
use crate::color::{ColorComponents, InPlaceError, ToLuma, ToRgb};
use crate::function::ActiveTransferFunction;
use crate::x_object::image::ImageXObject;
use crate::{ImageData, LumaData, RgbData};
use hayro_syntax::object::Stream;
use hayro_syntax::object::dict::keys::*;
use smallvec::SmallVec;

pub(crate) struct DecodedImage {
    pub(crate) image: ImageData,
    pub(crate) alpha: Option<LumaData>,
}

pub(crate) fn decode_image(
    obj: &ImageXObject<'_>,
    target_dimension: Option<(u32, u32)>,
) -> Option<DecodedImage> {
    ImageDecoder::new(obj, target_dimension)?.decode()
}

struct ImageDecoder<'a, 'b> {
    obj: &'a ImageXObject<'b>,
    ctx: DecodeContext<'b>,
    target_dimension: Option<(u32, u32)>,
    color_key_mask: Option<SmallVec<[u16; 4]>>,
}

impl<'a, 'b> ImageDecoder<'a, 'b> {
    fn new(obj: &'a ImageXObject<'b>, target_dimension: Option<(u32, u32)>) -> Option<Self> {
        let dict = obj.stream.dict();
        let color_key_mask = dict.get::<SmallVec<[u16; 4]>>(MASK);
        let is_indexed = obj.color_space.as_ref().is_some_and(|cs| cs.is_indexed());
        let has_equally_sized_mask = dict.get::<u8>(SMASK_IN_DATA) == Some(1)
            || dict
                .get::<Stream<'_>>(SMASK)
                .or_else(|| dict.get::<Stream<'_>>(MASK))
                .is_some_and(|mask| {
                    let dict = mask.dict();

                    dict.get::<u32>(WIDTH) == Some(obj.width())
                        && dict.get::<u32>(HEIGHT) == Some(obj.height())
                });
        // Averaging would mix palette indices, color-key samples and pixels hidden by the mask into
        // visible ones.
        let target_dimension = target_dimension
            .filter(|_| !is_indexed && !has_equally_sized_mask && color_key_mask.is_none());
        let ctx = decode_context(obj, target_dimension)?;

        Some(Self {
            obj,
            ctx,
            target_dimension,
            color_key_mask,
        })
    }

    fn decode(mut self) -> Option<DecodedImage> {
        let (mut image, color_key_mask) = self.decode_image()?;
        let alpha = self.decode_alpha(&mut image, color_key_mask);

        Some(DecodedImage { image, alpha })
    }

    // The color-key mask is decoded early when the raw samples are consumed in place.
    fn decode_image(&mut self) -> Option<(ImageData, Option<LumaData>)> {
        let num_components = self.ctx.color_space.num_components() as usize;

        // To prevent a panic when calling the `chunks` method.
        if num_components == 0 {
            return None;
        }

        let direct_invert = self
            .ctx
            .direct_inversion()
            .filter(|_| self.ctx.bits_per_component == 8);
        let mut color_key_mask = None;

        let mut components = if let Some(invert) = direct_invert {
            self.ctx.height = fix_image_length(
                self.ctx.decoded.data.to_mut(),
                self.ctx.width,
                self.ctx.height,
                num_components,
            )?;
            color_key_mask = self.decode_color_key_mask();

            if invert {
                for value in self.ctx.decoded.data.to_mut() {
                    *value = 255 - *value;
                }
            }

            core::mem::take(&mut self.ctx.decoded.data).into_owned()
        } else {
            let mut components = decode_u8_samples(
                &self.ctx.decoded.data,
                self.ctx.width,
                self.ctx.height,
                &self.ctx.color_space,
                self.ctx.bits_per_component,
                &self.ctx.decode_arr,
            )?;

            self.ctx.height = fix_image_length(
                &mut components,
                self.ctx.width,
                self.ctx.height,
                num_components,
            )?;

            components
        };

        if self
            .obj
            .transfer_function
            .as_ref()
            .is_none_or(|t| matches!(t, ActiveTransferFunction::Single(_)))
            && self.ctx.color_space.to_luma(&mut components).is_some()
        {
            if let Some(transfer_function) = &self.obj.transfer_function {
                transfer_function.apply_to(&mut components);
            }

            let luma = LumaData {
                data: components,
                width: self.ctx.width,
                height: self.ctx.height,
                interpolate: self.obj.interpolate,
                scale_factors: self.ctx.scale_factors,
            };

            return Some((ImageData::Luma(luma), color_key_mask));
        }

        let mut rgb_data = self.convert_to_rgb(components)?;

        if let Some(transfer_function) = &self.obj.transfer_function {
            transfer_function.apply_to(&mut rgb_data.data);
        }

        Some((ImageData::Rgb(rgb_data), color_key_mask))
    }

    fn convert_to_rgb(&self, mut decoded: Vec<u8>) -> Option<RgbData> {
        match self.ctx.color_space.convert_in_place(&mut decoded) {
            Ok(()) => {}
            Err(InPlaceError::Unsupported) => {
                let mut output = vec![0; self.ctx.width as usize * self.ctx.height as usize * 3];
                self.ctx.color_space.convert(&decoded, &mut output)?;
                decoded = output;
            }
            Err(InPlaceError::Failed) => return None,
        }

        Some(RgbData {
            data: decoded,
            width: self.ctx.width,
            height: self.ctx.height,
            interpolate: self.obj.interpolate,
            scale_factors: self.ctx.scale_factors,
        })
    }

    fn decode_alpha(
        &mut self,
        image: &mut ImageData,
        color_key_mask: Option<LumaData>,
    ) -> Option<LumaData> {
        if let Some((alpha, matte_rgb)) = self.resolve_matte()
            && alpha.width == self.ctx.width
            && alpha.height == self.ctx.height
        {
            unpremultiply(image, &alpha.data, &matte_rgb);

            return Some(alpha);
        }

        // Drop an invalid alpha channel so the image itself still renders (PDFJS-19611).
        let dict = self.obj.stream.dict();

        if let Some(1) = dict.get::<u8>(SMASK_IN_DATA) {
            let mut data = self
                .ctx
                .decoded
                .image_data
                .as_mut()
                .and_then(|image| image.alpha.take())?;
            self.ctx.height = fix_image_length(&mut data, self.ctx.width, self.ctx.height, 1)?;

            Some(LumaData {
                data,
                width: self.ctx.width,
                height: self.ctx.height,
                interpolate: self.obj.interpolate,
                scale_factors: self.ctx.scale_factors,
            })
            // `SMask` takes precedence over `Mask`.
        } else if let Some(s_mask) = dict
            .get::<Stream<'_>>(SMASK)
            .or_else(|| dict.get::<Stream<'_>>(MASK))
        {
            let obj = ImageXObject::new_mask(&s_mask, &self.obj.warning_sink, &self.obj.cache)?;

            decode_mask(&obj, self.target_dimension)
        } else {
            color_key_mask.or_else(|| self.decode_color_key_mask())
        }
    }

    fn resolve_matte(&self) -> Option<(LumaData, [u8; 3])> {
        let s_mask = self.obj.stream.dict().get::<Stream<'_>>(SMASK)?;
        let matte = s_mask.dict().get::<ColorComponents>(MATTE)?;

        if matte.len() != self.ctx.color_space.num_components() as usize {
            return None;
        }

        // Matte is applied in RGB rather than the image's color space.
        let mut matte_rgb = [0_u8; 3];
        self.ctx.color_space.convert_values(&matte, &mut matte_rgb);

        let mask_obj = ImageXObject::new_mask(&s_mask, &self.obj.warning_sink, &self.obj.cache)?;
        let alpha = decode_mask(&mask_obj, self.target_dimension)?;

        Some((alpha, matte_rgb))
    }

    fn decode_color_key_mask(&self) -> Option<LumaData> {
        let color_key_mask = self.color_key_mask.as_deref()?;
        let num_components = self.ctx.color_space.num_components() as usize;
        let components = unpack_samples(
            &self.ctx.decoded.data,
            self.ctx.width,
            self.ctx.height,
            num_components,
            self.ctx.bits_per_component,
        )?;
        let mut data = Vec::with_capacity(self.ctx.width as usize * self.ctx.height as usize);

        for pixel in components.chunks_exact(num_components) {
            let mut value = 0;

            for (component, min_max) in pixel.iter().zip(color_key_mask.as_chunks::<2>().0) {
                if *component > min_max[1] || *component < min_max[0] {
                    value = 255;
                }
            }

            data.push(value);
        }

        let height = fix_image_length(&mut data, self.ctx.width, self.ctx.height, 1)?;

        Some(LumaData {
            data,
            width: self.ctx.width,
            height,
            interpolate: self.obj.interpolate,
            scale_factors: self.ctx.scale_factors,
        })
    }
}

fn unpremultiply(image: &mut ImageData, alpha: &[u8], matte_rgb: &[u8]) {
    match image {
        ImageData::Rgb(rgb) => {
            for (pixel, &a) in rgb.data.as_chunks_mut::<3>().0.iter_mut().zip(alpha.iter()) {
                if a == 0 {
                    continue;
                }
                let inv_alpha = 255.0 / a as f32;
                for (c, &m) in pixel.iter_mut().zip(matte_rgb.iter()) {
                    let m = m as f32;
                    *c = (m + (*c as f32 - m) * inv_alpha) as u8;
                }
            }
        }
        ImageData::Luma(luma) => {
            let m = matte_rgb[0] as f32;
            for (c, &a) in luma.data.iter_mut().zip(alpha.iter()) {
                if a == 0 {
                    continue;
                }
                let inv_alpha = 255.0 / a as f32;
                *c = (m + (*c as f32 - m) * inv_alpha) as u8;
            }
        }
    }
}
