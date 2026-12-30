use crate::Renderer;
use crate::resize::{resize_luma, resize_rgb_to_rgba};
use fearless_simd::{Level, Select, Simd, SimdBase, SimdInto, mask8x32, u8x32, u16x16};
use hayro_interpret::util::x_y_advances;
use hayro_interpret::{ImageData, ImageDrawProps, LumaData, Paint};
use kurbo::{Affine, Point, Rect};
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
                                let mask_pix = self.render_offscreen(width, height, |r| {
                                    r.ctx.set_transform(transform);
                                    r.draw_colored_alpha([255; 3], stencil);
                                });

                                self.ctx.push_layer(
                                    None,
                                    Some(self.ctx.blend_mode()),
                                    None,
                                    Some(Mask::new_luminance(&mask_pix)),
                                    None,
                                );
                                self.ctx.set_transform(transform);
                                let bbox = || stencil_rect;
                                self.with_paint(paint, bbox, false, |r| {
                                    r.ctx.fill_rect(&stencil_rect);
                                });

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
            .set_aliasing_threshold(self.global.settings.aliasing_threshold);
    }

    fn draw_raster(&mut self, image: ImageData, alpha: Option<LumaData>) {
        let force_interpolation = self.global.settings.force_image_interpolation;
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
        let level = self.global.level;

        // TODO: Pass luma and RGB images on without converting them once `vello_cpu` supports them.
        let rgba = match (image, alpha) {
            (ImageData::Luma(luma), None) => {
                let luma = match target {
                    Some(target) => resize_luma(level, &luma.data, size, target.size),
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
                        resize_luma(level, &luma, size, target.size)
                    };
                    let resized_alpha = resize_luma(level, &alpha.data, size, target.size);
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
            (ImageData::Rgb(rgb), None) => match target {
                Some(target) => resize_rgb_to_rgba(level, &rgb.data, size, target.size),
                None => rgb
                    .data
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
                    .collect(),
            },
            (ImageData::Rgb(rgb), Some(alpha)) => match target {
                Some(target) => {
                    let mut rgba = {
                        let mut rgb = rgb.data;
                        premultiply_with_alpha::<3>(level, &mut rgb, &alpha.data);
                        resize_rgb_to_rgba(level, &rgb, size, target.size)
                    };
                    let resized_alpha = resize_luma(level, &alpha.data, size, target.size);
                    drop(alpha);

                    for (pixel, alpha) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(resized_alpha)
                    {
                        pixel[3] = alpha;
                    }

                    rgba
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
        let interpolate = alpha.interpolate || self.global.settings.force_image_interpolation;
        let size = (alpha.width, alpha.height);
        let target = self.resize_target(size);

        let alpha = match target {
            Some(target) => resize_luma(self.global.level, &alpha.data, size, target.size),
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

    fn resize_target(&self, (width, height): (u32, u32)) -> Option<ResizeTarget> {
        let transform = *self.ctx.transform();
        let (x, y) = x_y_advances(&transform);
        let (x, y) = (x.length(), y.length());

        if x >= 1.0 && y >= 1.0 {
            return None;
        }

        let (width, height) = (width as f64, height as f64);
        let mut size = (width * x, height * y);
        let mut origin = transform * Point::ORIGIN;

        if !self.in_type3_glyph {
            let right = (transform * Point::new(width, 0.0)).round();
            let bottom = (transform * Point::new(0.0, height)).round();
            origin = origin.round();
            size = (
                right.distance(origin).round().max(1.0),
                bottom.distance(origin).round().max(1.0),
            );
        }

        let pixel_count = |len: f64| len.ceil().clamp(1.0, (u16::MAX / 2) as f64);
        let target = (pixel_count(size.0), pixel_count(size.1));
        let scale = Affine::scale_non_uniform(size.0 / (target.0 * x), size.1 / (target.1 * y));

        Some(ResizeTarget {
            size: (target.0 as u32, target.1 as u32),
            transform: (transform * scale).with_translation(origin.to_vec2()),
        })
    }

    fn draw_premultiplied(
        &mut self,
        mut rgba: Vec<u8>,
        (mut width, mut height): (u32, u32),
        target: Option<ResizeTarget>,
        interpolate: bool,
        mut may_have_transparency: bool,
    ) {
        let mut quality = if interpolate {
            ImageQuality::Medium
        } else {
            ImageQuality::Low
        };
        let mut transform = *self.ctx.transform();
        let mut area = Rect::new(0.0, 0.0, width as f64, height as f64);

        if let Some(target) = target {
            (width, height) = target.size;
            transform = target.transform;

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
            area = area.inflate(
                2.0 * area.width() / width as f64,
                2.0 * area.height() / height as f64,
            );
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

        let image = Image {
            image: ImageSource::Pixmap(Arc::new(pixmap)),
            sampler: ImageSampler {
                x_extend: peniko::Extend::Pad,
                y_extend: peniko::Extend::Pad,
                quality,
                alpha: 1.0,
            },
        };

        self.ctx
            .set_paint_transform(self.ctx.transform().inverse() * transform);
        self.ctx.set_paint(image);
        self.ctx.fill_rect(&area);
        self.ctx.set_paint_transform(Affine::IDENTITY);
    }
}

#[derive(Clone, Copy)]
struct ResizeTarget {
    size: (u32, u32),
    transform: Affine,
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
