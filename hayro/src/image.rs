use crate::Renderer;
use fearless_simd::{Level, Select, Simd, SimdBase, SimdInto, mask8x32, u8x32, u16x16};
use hayro_interpret::util::x_y_advances;
use hayro_interpret::{FillRule, ImageData, ImageDrawProps, LumaData, Paint};
use kurbo::{Affine, Rect};
use pic_scale::{
    ImageSize, ImageStore, ImageStoreMut, PicScaleError, Resampling, ResamplingFunction, Scaler,
};
use std::sync::Arc;
use vello_cpu::peniko::{Compose, Fill, ImageQuality, ImageSampler, Mix};
use vello_cpu::{Image, ImageSource, Mask, PixelMetadata, Pixmap, peniko};

impl Renderer<'_> {
    pub(super) fn draw_pdf_image<'a>(
        &mut self,
        image: hayro_interpret::Image<'a, '_>,
        props: ImageDrawProps<'a>,
    ) {
        let local = Rect::new(0.0, 0.0, image.width() as f64, image.height() as f64);
        if self.misses_target(props.transform.transform_rect_bbox(local)) {
            return;
        }

        self.apply_image_props(&props);
        let mut transform = props.transform;
        self.ctx.set_paint_transform(Affine::IDENTITY);
        self.ctx.set_aliasing_threshold(Some(1));

        let (x, y) = x_y_advances(&transform);
        let target_width = (x.length() * image.width() as f64).ceil() as u32;
        let target_height = (y.length() * image.height() as f64).ceil() as u32;

        match image {
            hayro_interpret::Image::Stencil(s) => {
                s.with_stencil(
                    |stencil, paint| {
                        transform *= Affine::scale_non_uniform(
                            stencil.scale_factors.0 as f64,
                            stencil.scale_factors.1 as f64,
                        );

                        match paint {
                            Paint::Color(c) => {
                                let color = c.to_rgba().to_rgba8();
                                let alpha = color[3];

                                let blend_mode = self.ctx.blend_mode();
                                let push_layer =
                                    alpha != 255 || blend_mode != peniko::BlendMode::default();
                                self.ctx.set_transform(transform);
                                if push_layer {
                                    self.ctx.push_layer(
                                        None,
                                        Some(blend_mode),
                                        Some(alpha as f32 / 255.0),
                                        None,
                                        None,
                                    );
                                }
                                let old_rule = *self.ctx.fill_rule();
                                self.ctx.set_fill_rule(Fill::NonZero);

                                self.draw_colored_alpha([color[0], color[1], color[2]], stencil);

                                if push_layer {
                                    self.ctx.pop_layer();
                                }

                                self.ctx.set_fill_rule(old_rule);
                            }
                            Paint::Pattern(_) => {
                                let (width, height) = (self.ctx.width(), self.ctx.height());
                                let stencil_rect = Rect::new(
                                    0.0,
                                    0.0,
                                    stencil.width as f64,
                                    stencil.height as f64,
                                );
                                let mask_pix = {
                                    let mut ctx = self.child_context(width, height);
                                    let mut sub_renderer = Renderer::new(&mut ctx, self.global);
                                    let mut sub_pix = Pixmap::new(width, height);
                                    sub_renderer.ctx.set_transform(transform);
                                    sub_renderer.draw_colored_alpha([255; 3], stencil);
                                    sub_renderer.ctx.flush();
                                    let mut resources = vello_cpu::Resources::default();
                                    sub_renderer.ctx.render(&mut sub_pix, &mut resources);
                                    sub_pix
                                };

                                self.ctx.push_layer(
                                    None,
                                    Some(self.ctx.blend_mode()),
                                    None,
                                    Some(Mask::new_luminance(&mask_pix)),
                                    None,
                                );
                                self.ctx.set_transform(transform);

                                let clip_path = self.set_paint(paint, || stencil_rect, false);
                                if let Some(clip_path) = clip_path.as_ref() {
                                    self.push_clip_path_inner(clip_path, FillRule::NonZero);
                                }
                                self.ctx.fill_rect(&stencil_rect);
                                if clip_path.is_some() {
                                    self.ctx.pop_clip();
                                }

                                self.ctx.pop_layer();
                            }
                        };
                    },
                    Some((target_width, target_height)),
                );
            }
            hayro_interpret::Image::Raster(r) => {
                r.with_rgba(
                    |image, alpha| {
                        let (sx, sy) = image.scale_factors();
                        transform *= Affine::scale_non_uniform(sx as f64, sy as f64);
                        self.ctx.set_transform(transform);
                        self.draw_raster(image, alpha);
                    },
                    Some((target_width, target_height)),
                );
            }
        }

        self.ctx
            .set_aliasing_threshold(self.global.aliasing_threshold);
    }

    fn draw_raster(&mut self, image: ImageData, alpha: Option<LumaData>) {
        let force_interpolation = self.global.force_image_interpolation;
        let interpolate = image.interpolate() || force_interpolation;
        let size = (image.width(), image.height());

        let alpha = match alpha {
            Some(alpha)
                if (alpha.width, alpha.height) != size
                    || (alpha.interpolate || force_interpolation) != interpolate =>
            {
                return self.draw_raster_with_alpha_mask(image, alpha);
            }
            alpha => alpha,
        };

        let target = self.resize_target(size);
        let has_alpha = alpha.is_some();
        let (level, scaler) = (self.global.level, &self.global.scaler);

        let rgba = match (image, alpha) {
            (ImageData::Luma(luma), None) => {
                let luma = match target {
                    Some(target) => resize_luma(scaler, &luma.data, size, target),
                    None => luma.data,
                };

                let mut rgba = vec![0; luma.len() * 4];
                for (out, g) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(&luma) {
                    *out = [*g, *g, *g, 255];
                }
                rgba
            }
            (ImageData::Luma(luma), Some(alpha)) => match target {
                Some(target) => {
                    let luma = {
                        let mut luma = luma.data;
                        premultiply_with_alpha::<1>(level, &mut luma, &alpha.data);
                        resize_luma(scaler, &luma, size, target)
                    };
                    let resized_alpha = resize_luma(scaler, &alpha.data, size, target);
                    drop(alpha);

                    luma.iter()
                        .zip(resized_alpha)
                        .flat_map(|(g, a)| [*g, *g, *g, a])
                        .collect()
                }
                None => {
                    let mut rgba = luma
                        .data
                        .iter()
                        .zip(&alpha.data)
                        .flat_map(|(g, a)| [*g, *g, *g, *a])
                        .collect::<Vec<_>>();
                    premultiply_rgba(level, &mut rgba);
                    rgba
                }
            },
            (ImageData::Rgb(rgb), None) => {
                let rgb = match target {
                    Some(target) => resize_rgb(scaler, &rgb.data, size, target),
                    None => rgb.data,
                };

                rgb.as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
                    .collect()
            }
            (ImageData::Rgb(rgb), Some(alpha)) => match target {
                Some(target) => {
                    let rgb = {
                        let mut rgb = rgb.data;
                        premultiply_with_alpha::<3>(level, &mut rgb, &alpha.data);
                        resize_rgb(scaler, &rgb, size, target)
                    };
                    let resized_alpha = resize_luma(scaler, &alpha.data, size, target);
                    drop(alpha);

                    rgb.as_chunks::<3>()
                        .0
                        .iter()
                        .zip(resized_alpha)
                        .flat_map(|(rgb, a)| [rgb[0], rgb[1], rgb[2], a])
                        .collect()
                }
                None => {
                    let mut rgba = rgb
                        .data
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(alpha.data)
                        .flat_map(|(rgb, a)| [rgb[0], rgb[1], rgb[2], a])
                        .collect::<Vec<_>>();
                    premultiply_rgba(level, &mut rgba);
                    rgba
                }
            },
        };

        self.draw_premultiplied(rgba, size, target, interpolate, has_alpha);
    }

    fn draw_colored_alpha(&mut self, color: [u8; 3], alpha: LumaData) {
        let interpolate = alpha.interpolate || self.global.force_image_interpolation;
        let size = (alpha.width, alpha.height);
        let target = self.resize_target(size);

        let alpha = match target {
            Some(target) => resize_luma(&self.global.scaler, &alpha.data, size, target),
            None => alpha.data,
        };

        let [r, g, b] = color;
        let mut rgba = alpha.iter().flat_map(|a| [r, g, b, *a]).collect::<Vec<_>>();
        premultiply_rgba(self.global.level, &mut rgba);

        self.draw_premultiplied(rgba, size, target, interpolate, true);
    }

    fn draw_raster_with_alpha_mask(&mut self, image: ImageData, alpha: LumaData) {
        let image_transform = *self.ctx.transform();
        let mask_transform = image_transform
            * Affine::scale_non_uniform(
                image.width() as f64 / alpha.width as f64,
                image.height() as f64 / alpha.height as f64,
            );

        self.ctx.push_layer(None, None, None, None, None);
        self.ctx.set_transform(image_transform);
        self.draw_raster(image, None);

        self.ctx.push_layer(
            None,
            Some(peniko::BlendMode::new(Mix::Normal, Compose::DestIn)),
            None,
            None,
            None,
        );
        self.ctx.set_transform(mask_transform);
        self.draw_colored_alpha([0; 3], alpha);
        self.ctx.pop_layer();
        self.ctx.pop_layer();
        self.ctx.set_transform(image_transform);
    }

    fn resize_target(&self, (width, height): (u32, u32)) -> Option<(u32, u32)> {
        let (x, y) = x_y_advances(self.ctx.transform());
        let (x_scale, y_scale) = (x.length() as f32, y.length() as f32);

        (x_scale < 1.0 || y_scale < 1.0).then(|| {
            let scale = |len: u32, scale: f32| {
                (len as f32 * scale)
                    .ceil()
                    .max(1.0)
                    .min((u16::MAX / 2) as f32) as u32
            };

            (scale(width, x_scale), scale(height, y_scale))
        })
    }

    fn draw_premultiplied(
        &mut self,
        mut rgba: Vec<u8>,
        (mut width, mut height): (u32, u32),
        target: Option<(u32, u32)>,
        interpolate: bool,
        mut may_have_transparency: bool,
    ) {
        let mut quality = if interpolate {
            ImageQuality::Medium
        } else {
            ImageQuality::Low
        };
        let mut transform = Affine::IDENTITY;

        if let Some((new_width, new_height)) = target {
            transform = Affine::scale_non_uniform(
                width as f64 / new_width as f64,
                height as f64 / new_height as f64,
            );
            (width, height) = (new_width, new_height);

            if self.in_type3_glyph {
                quality = ImageQuality::High;
            }
        }

        // Pad Type3 glyph images with transparent pixels so edge sampling doesn't make them look bold.
        if self.in_type3_glyph {
            let mut padded_image = vec![];
            padded_image.extend(vec![0; (4 * width as usize + 16) * 2]);

            for row in rgba.chunks_exact(width as usize * 4) {
                padded_image.extend([0; 8]);
                padded_image.extend(row);
                padded_image.extend([0; 8]);
            }

            padded_image.extend(vec![0; (4 * width as usize + 16) * 2]);
            width += 4;
            height += 4;
            transform *= Affine::translate((-2.0, -2.0));
            may_have_transparency = true;

            rgba = padded_image;
        }

        let pixmap = Pixmap::from_parts(
            rgba,
            width as u16,
            height as u16,
            PixelMetadata {
                may_have_transparency,
                ..Default::default()
            },
        );

        let transform = *self.ctx.transform() * transform;
        self.draw_pixmap(Arc::new(pixmap), quality, transform);
    }

    fn draw_pixmap(&mut self, pixmap: Arc<Pixmap>, quality: ImageQuality, transform: Affine) {
        let (width, height) = (pixmap.width(), pixmap.height());
        let image = Image {
            image: ImageSource::Pixmap(pixmap),
            sampler: ImageSampler {
                x_extend: peniko::Extend::Pad,
                y_extend: peniko::Extend::Pad,
                quality,
                alpha: 1.0,
            },
        };

        self.ctx.set_transform(transform);
        self.ctx.set_paint(image);
        self.ctx
            .fill_rect(&Rect::new(0.0, 0.0, width as f64, height as f64));
    }
}

// Hermite has no negative weights, so resampled premultiplied color never exceeds alpha.
pub(super) const RESAMPLING_FUNCTION: ResamplingFunction = ResamplingFunction::Hermite;

fn resize_luma(scaler: &Scaler, data: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    resize::<1>(data, from, to, |source, target| {
        scaler.plan_planar_resampling(source, target)
    })
}

fn resize_rgb(scaler: &Scaler, data: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    resize::<3>(data, from, to, |source, target| {
        scaler.plan_rgb_resampling(source, target)
    })
}

fn resize<const N: usize>(
    data: &[u8],
    (src_width, src_height): (u32, u32),
    (new_width, new_height): (u32, u32),
    plan: impl FnOnce(ImageSize, ImageSize) -> Result<Arc<Resampling<u8, N>>, PicScaleError>,
) -> Vec<u8> {
    let source_size = ImageSize::new(src_width as usize, src_height as usize);
    let target_size = ImageSize::new(new_width as usize, new_height as usize);
    let src =
        ImageStore::<u8, N>::from_slice(data, src_width as usize, src_height as usize).unwrap();
    let mut out = vec![0; new_width as usize * new_height as usize * N];
    let mut dst =
        ImageStoreMut::<u8, N>::from_slice(&mut out, new_width as usize, new_height as usize)
            .unwrap();
    let plan = plan(source_size, target_size).unwrap();
    plan.resample(&src, &mut dst).unwrap();
    out
}

fn premultiply_with_alpha<const N: usize>(level: Level, color: &mut [u8], alpha: &[u8]) {
    let simd_pixels = alpha.len() / 32 * 32;
    let (simd_color, tail_color) = color.split_at_mut(simd_pixels * N);
    let (simd_alpha, tail_alpha) = alpha.split_at(simd_pixels);

    #[inline(always)]
    fn premultiply_luma_simd<S: Simd>(simd: S, luma: &mut [u8], alpha: &[u8]) {
        for (luma, alpha) in luma
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .zip(alpha.as_chunks::<32>().0)
        {
            let premultiplied = normalized_mul(
                simd,
                u8x32::from_slice(simd, luma),
                u8x32::from_slice(simd, alpha),
            );
            premultiplied.store_slice(luma);
        }
    }

    #[inline(always)]
    fn premultiply_rgb_simd<S: Simd>(simd: S, rgb: &mut [u8], alpha: &[u8]) {
        const ALPHA_INDICES: [[u8; 16]; 3] = [
            [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5],
            [5, 5, 6, 6, 6, 7, 7, 7, 8, 8, 8, 9, 9, 9, 10, 10],
            [
                10, 11, 11, 11, 12, 12, 12, 13, 13, 13, 14, 14, 14, 15, 15, 15,
            ],
        ];

        let [i0, i1, i2] = ALPHA_INDICES;
        let (i0, i1, i2) = (i0.simd_into(simd), i1.simd_into(simd), i2.simd_into(simd));

        for (rgb, alpha) in rgb
            .as_chunks_mut::<96>()
            .0
            .iter_mut()
            .zip(alpha.as_chunks::<32>().0)
        {
            let (low, high) = simd.split_u8x32(u8x32::from_slice(simd, alpha));
            let alphas = [
                simd.combine_u8x16(
                    simd.swizzle_dyn_u8x16(low, i0),
                    simd.swizzle_dyn_u8x16(low, i1),
                ),
                simd.combine_u8x16(
                    simd.swizzle_dyn_u8x16(low, i2),
                    simd.swizzle_dyn_u8x16(high, i0),
                ),
                simd.combine_u8x16(
                    simd.swizzle_dyn_u8x16(high, i1),
                    simd.swizzle_dyn_u8x16(high, i2),
                ),
            ];

            for (rgb, alpha) in rgb.as_chunks_mut::<32>().0.iter_mut().zip(alphas) {
                normalized_mul(simd, u8x32::from_slice(simd, rgb), alpha).store_slice(rgb);
            }
        }
    }

    if N == 1 {
        fearless_simd::dispatch!(level, simd => premultiply_luma_simd(simd, simd_color, simd_alpha));
    } else {
        fearless_simd::dispatch!(level, simd => premultiply_rgb_simd(simd, simd_color, simd_alpha));
    }

    for (pixel, a) in tail_color.as_chunks_mut::<N>().0.iter_mut().zip(tail_alpha) {
        for c in pixel {
            *c = div_255(u16::from(*c) * u16::from(*a)) as u8;
        }
    }
}

fn premultiply_rgba(level: Level, data: &mut [u8]) {
    let simd_len = data.len() / 32 * 32;
    let (simd_data, tail) = data.split_at_mut(simd_len);

    #[inline(always)]
    fn premultiply_rgba_simd<S: Simd>(simd: S, data: &mut [u8]) {
        let alpha_lanes: mask8x32<S> = [
            0, 0, 0, -1, 0, 0, 0, -1, 0, 0, 0, -1, 0, 0, 0, -1, 0, 0, 0, -1, 0, 0, 0, -1, 0, 0, 0,
            -1, 0, 0, 0, -1,
        ]
        .simd_into(simd);
        for chunk in data.as_chunks_mut::<32>().0 {
            let rgba = u8x32::from_slice(simd, chunk);
            let premultiplied = normalized_mul(simd, rgba, rgba.splat_4th());
            alpha_lanes.select(rgba, premultiplied).store_slice(chunk);
        }
    }

    fearless_simd::dispatch!(level, simd => premultiply_rgba_simd(simd, simd_data));

    for pixel in tail.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        pixel[0] = div_255(u16::from(pixel[0]) * alpha) as u8;
        pixel[1] = div_255(u16::from(pixel[1]) * alpha) as u8;
        pixel[2] = div_255(u16::from(pixel[2]) * alpha) as u8;
    }
}

trait Splat4thExt {
    fn splat_4th(self) -> Self;
}

impl<S: Simd> Splat4thExt for u8x32<S> {
    #[inline(always)]
    fn splat_4th(self) -> Self {
        [
            self[3], self[3], self[3], self[3], self[7], self[7], self[7], self[7], self[11],
            self[11], self[11], self[11], self[15], self[15], self[15], self[15], self[19],
            self[19], self[19], self[19], self[23], self[23], self[23], self[23], self[27],
            self[27], self[27], self[27], self[31], self[31], self[31], self[31],
        ]
        .simd_into(self.simd)
    }
}

#[inline(always)]
fn normalized_mul<S: Simd>(simd: S, a: u8x32<S>, b: u8x32<S>) -> u8x32<S> {
    let (a_low, a_high) = simd.widen_u8x32(a);
    let (b_low, b_high) = simd.widen_u8x32(b);
    simd.narrow_u16x16((a_low * b_low).div_255(), (a_high * b_high).div_255())
}

trait Div255Ext {
    fn div_255(self) -> Self;
}

impl<S: Simd> Div255Ext for u16x16<S> {
    #[inline(always)]
    fn div_255(self) -> Self {
        (self + Self::splat(self.simd, 255)) >> 8
    }
}

#[inline(always)]
const fn div_255(value: u16) -> u16 {
    (value + 255) >> 8
}
