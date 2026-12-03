use crate::{Renderer, convert_fill_rule};
use hayro_interpret::{ClipPath, FillRule};
use kurbo::{Affine, BezPath, Rect};

impl Renderer<'_> {
    pub(super) fn push_clip_path_inner(&mut self, clip_path: &BezPath, fill: FillRule) {
        let old_transform = *self.ctx.transform();

        self.ctx.set_fill_rule(convert_fill_rule(fill));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_path(clip_path);

        self.ctx.set_transform(old_transform);
    }

    pub(super) fn push_clip_path(&mut self, clip_path: &ClipPath) {
        self.push_clip_bounds(kurbo::Shape::bounding_box(&clip_path.path));
        self.push_clip_path_inner(&clip_path.path, clip_path.fill);
    }

    fn push_clip_bounds(&mut self, bounds: Rect) {
        let bounds = match self.clip_bounds.last() {
            Some(outer) => outer.intersect(bounds),
            None => bounds,
        };
        self.clip_bounds.push(bounds);
    }

    pub(super) fn push_clip_rect(&mut self, rect: &Rect) {
        self.push_clip_bounds(*rect);
        self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_rect(rect);
    }

    pub(super) fn pop_clip(&mut self) {
        // The crop box clip in `render_into` is pushed directly on the
        // context, so this may be empty.
        self.clip_bounds.pop();
        self.ctx.pop_clip();
    }
}
