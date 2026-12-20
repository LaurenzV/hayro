use super::decode::{DecodedImage, decode_image, decode_mask};
use super::with_optional_content;
use crate::cache::Cache;
use crate::color::ColorSpace;
use crate::context::Context;
use crate::device::Device;
use crate::function::ActiveTransferFunction;
use crate::{CacheKey, ImageData, LumaData, WarningSinkFn};
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::{Object, Stream};
use hayro_syntax::page::Resources;

/// An image `XObject` or inline image.
#[derive(Clone)]
pub struct Image<'a> {
    width: u32,
    height: u32,
    pub(crate) color_space: Option<ColorSpace>,
    pub(crate) cache: Cache,
    pub(crate) interpolate: bool,
    pub(crate) kind: ImageKind,
    pub(crate) stream: Stream<'a>,
    pub(crate) transfer_function: Option<ActiveTransferFunction>,
    pub(crate) warning_sink: WarningSinkFn,
}

impl<'a> Image<'a> {
    /// Return the image stream.
    pub fn raw(&self) -> &Stream<'a> {
        &self.stream
    }

    /// Whether the image is a stencil mask, painted with the fill paint.
    pub fn is_stencil(&self) -> bool {
        self.kind == ImageKind::StencilMask
    }

    /// Return the colour space of the image, if it has one.
    pub fn color_space(&self) -> Option<&ColorSpace> {
        self.color_space.as_ref().filter(|_| !self.is_stencil())
    }

    /// Run `func` with the decoded RGB and alpha data, optionally hinting at the desired resolution.
    pub fn with_rgba(
        &self,
        func: impl FnOnce(ImageData, Option<LumaData>),
        target_dimension: Option<(u32, u32)>,
    ) {
        if let Some(decoded) = self.decoded_image(target_dimension) {
            func(decoded.image, decoded.alpha);
        }
    }

    /// Run `func` with the decoded stencil data, optionally hinting at the desired resolution.
    pub fn with_stencil(&self, func: impl FnOnce(LumaData), target_dimension: Option<(u32, u32)>) {
        if let Some(decoded) = self.decoded_mask(target_dimension) {
            func(decoded);
        }
    }

    // Hidden: clients should use the dimensions of the decoded data.
    #[doc(hidden)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[doc(hidden)]
    pub fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn new(
        stream: &Stream<'a>,
        context: &Context<'_>,
        resources: &Resources<'_>,
    ) -> Option<Self> {
        let dict = stream.dict();
        let cache = context.object_cache();

        let (kind, color_space) = if is_stencil_mask(stream) {
            (ImageKind::StencilMask, Some(ColorSpace::device_gray()))
        } else {
            let cs_obj = dict
                .get::<Object<'_>>(CS)
                .or_else(|| dict.get::<Object<'_>>(COLORSPACE));

            let color_space = cs_obj
                .clone()
                .and_then(|c| ColorSpace::new(c, cache))
                // Against the spec, some producers name color spaces in image XObjects (#1311).
                .or_else(|| {
                    cs_obj
                        .and_then(|c| c.into_name())
                        .and_then(|n| context.get_color_space(resources, &n))
                });

            (ImageKind::Image, color_space)
        };

        Self::new_inner(
            stream,
            kind,
            color_space,
            cache,
            &context.settings.warning_sink,
            context.compositing().transfer_function.clone(),
        )
    }

    pub(crate) fn new_mask(
        stream: &Stream<'a>,
        warning_sink: &WarningSinkFn,
        cache: &Cache,
    ) -> Option<Self> {
        let kind = if is_stencil_mask(stream) {
            ImageKind::StencilMask
        } else {
            ImageKind::Mask
        };

        Self::new_inner(
            stream,
            kind,
            Some(ColorSpace::device_gray()),
            cache,
            warning_sink,
            None,
        )
    }

    pub(crate) fn draw<'b>(
        &self,
        resources: &Resources<'b>,
        context: &mut Context<'b>,
        device: &mut impl Device<'b>,
    ) {
        with_optional_content(self.stream.dict(), context, |context| {
            device.draw_image(self, &context.cx(resources));
        });
    }

    pub(crate) fn decoded_mask(&self, target_dimension: Option<(u32, u32)>) -> Option<LumaData> {
        if !self.kind.is_mask() {
            return None;
        }

        decode_mask(self, target_dimension)
    }

    pub(crate) fn decoded_image(
        &self,
        target_dimension: Option<(u32, u32)>,
    ) -> Option<DecodedImage> {
        if self.kind.is_mask() {
            return None;
        }

        decode_image(self, target_dimension)
    }

    pub(crate) fn has_mask(&self) -> bool {
        let dict = self.stream.dict();

        dict.contains_key(SMASK_IN_DATA) || dict.contains_key(SMASK) || dict.contains_key(MASK)
    }

    fn new_inner(
        stream: &Stream<'a>,
        kind: ImageKind,
        color_space: Option<ColorSpace>,
        cache: &Cache,
        warning_sink: &WarningSinkFn,
        transfer_function: Option<ActiveTransferFunction>,
    ) -> Option<Self> {
        let dict = stream.dict();

        let interpolate = dict
            .get::<bool>(I)
            .or_else(|| dict.get::<bool>(INTERPOLATE))
            .unwrap_or(false);

        let width = dict.get::<u32>(W).or_else(|| dict.get::<u32>(WIDTH))?;
        let height = dict.get::<u32>(H).or_else(|| dict.get::<u32>(HEIGHT))?;

        if width == 0 || height == 0 {
            return None;
        }

        Some(Self {
            width,
            cache: cache.clone(),
            height,
            color_space,
            warning_sink: warning_sink.clone(),
            transfer_function,
            interpolate,
            stream: stream.clone(),
            kind,
        })
    }
}

impl CacheKey for Image<'_> {
    fn cache_key(&self) -> u128 {
        self.stream.cache_key()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageKind {
    Image,
    Mask,
    StencilMask,
}

impl ImageKind {
    fn is_mask(self) -> bool {
        self != Self::Image
    }
}

fn is_stencil_mask(stream: &Stream<'_>) -> bool {
    let dict = stream.dict();

    dict.get::<bool>(IM)
        .or_else(|| dict.get::<bool>(IMAGE_MASK))
        .unwrap_or(false)
}
