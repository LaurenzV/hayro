use crate::{Renderer, convert_blend_mode};
use hayro_interpret::{BlendMode, CacheKey, Mask as PdfMask, MaskType};
use vello_cpu::Mask;
use vello_cpu::color::palette::css::BLACK;
use vello_cpu::color::{AlphaColor, Srgb};

impl Renderer<'_> {
    pub(super) fn apply_soft_mask(&mut self, mask: Option<&PdfMask<'_>>) {
        if let Some(mask) = mask {
            let mask = self.soft_mask(mask);
            self.ctx.set_mask(mask);
        } else {
            self.ctx.reset_mask();
        }
    }

    pub(super) fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<PdfMask<'_>>,
        blend_mode: BlendMode,
    ) {
        let mask = mask.map(|mask| self.soft_mask(&mask));
        self.ctx.push_layer(
            None,
            Some(convert_blend_mode(blend_mode)),
            Some(opacity),
            mask,
            None,
        );
    }

    pub(super) fn pop_transparency_group(&mut self) {
        self.ctx.pop_layer();
    }

    fn soft_mask(&mut self, mask: &PdfMask<'_>) -> Mask {
        let key = mask.cache_key();
        if let Some(rendered) = self.soft_mask_cache.get(&key) {
            return rendered.clone();
        }

        let rendered = self.render_soft_mask(mask);
        self.soft_mask_cache.insert(key, rendered.clone());
        rendered
    }

    fn render_soft_mask(&self, mask: &PdfMask<'_>) -> Mask {
        let (width, height) = (self.ctx.width(), self.ctx.height());
        let pix = self.render_offscreen(width, height, |renderer| {
            let bg_color = mask.soft_mask.background_color().to_rgba();
            let apply_bg = bg_color.to_rgba8() != BLACK.to_rgba8().to_u8_array();

            if apply_bg {
                renderer
                    .ctx
                    .set_paint(AlphaColor::<Srgb>::new(bg_color.components()));
                let target = renderer.target();
                renderer.ctx.fill_rect(&target);
                renderer.ctx.push_layer(None, None, None, None, None);
            }

            mask.interpret(&mut *renderer);

            if apply_bg {
                renderer.ctx.pop_layer();
            }
        });

        let mut rendered_mask = match mask.soft_mask.mask_type() {
            MaskType::Luminosity => Mask::new_luminance(&pix),
            MaskType::Alpha => Mask::new_alpha(&pix),
        };

        if let Some(transfer_function) = mask.soft_mask.transfer_function() {
            // TODO: Allow deconstructing a mask in Vello CPU.
            let mut map = Vec::with_capacity(
                usize::from(rendered_mask.width()) * usize::from(rendered_mask.height()),
            );

            for y in 0..rendered_mask.height() {
                for x in 0..rendered_mask.width() {
                    map.push(rendered_mask.sample(x, y));
                }
            }

            transfer_function.apply_to(&mut map);
            rendered_mask = Mask::from_parts(map, rendered_mask.width(), rendered_mask.height());
        }

        rendered_mask
    }
}
