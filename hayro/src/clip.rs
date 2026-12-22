use crate::{Renderer, convert_fill_rule};
use hayro_interpret::{ClipPath, FillRule};
use kurbo::{Affine, BezPath};

impl Renderer<'_> {
    pub(super) fn push_clip_path_inner(&mut self, clip_path: &BezPath, fill: FillRule) {
        let old_transform = *self.ctx.transform();

        self.ctx.set_fill_rule(convert_fill_rule(fill));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_path(clip_path);

        self.ctx.set_transform(old_transform);
    }

    pub(super) fn push_clip_path(&mut self, clip_path: &ClipPath) {
        if let Some(rect) = clip_path.path.as_rect() {
            self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
            self.ctx.set_transform(Affine::IDENTITY);
            self.ctx.push_clip_rect(&rect);
        } else {
            self.push_clip_path_inner(&clip_path.path, clip_path.fill);
        }
    }

    pub(super) fn pop_clip(&mut self) {
        self.ctx.pop_clip();
    }
}
