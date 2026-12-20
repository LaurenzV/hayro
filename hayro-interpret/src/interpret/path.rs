use crate::FillRule;
use crate::context::Context;
use crate::device::{ClipPath, Device, PathOp};
use hayro_syntax::page::Resources;
use kurbo::{BezPath, PathEl, Point, Rect, Shape};

#[derive(Default)]
pub(crate) struct CurrentPath {
    path: BezPath,
    sub_path_start: Point,
    last_point: Point,
    pending_clip: Option<FillRule>,
}

impl CurrentPath {
    pub(crate) fn bez_path(&self) -> &BezPath {
        &self.path
    }

    pub(crate) fn move_to(&mut self, p: Point) {
        self.last_point = p;
        self.sub_path_start = p;
        self.path.move_to(p);
    }

    pub(crate) fn line_to(&mut self, p: Point) {
        if self.path.elements().is_empty() {
            return;
        }

        self.last_point = p;
        self.path.line_to(p);
    }

    pub(crate) fn curve_to(&mut self, p1: Point, p2: Point, p3: Point) {
        if self.path.elements().is_empty() {
            return;
        }

        self.last_point = p3;
        self.path.curve_to(p1, p2, p3);
    }

    pub(crate) fn curve_v(&mut self, p2: Point, p3: Point) {
        self.curve_to(self.last_point, p2, p3);
    }

    pub(crate) fn curve_y(&mut self, p1: Point, p3: Point) {
        self.curve_to(p1, p3, p3);
    }

    pub(crate) fn rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let rect = Rect::new(x, y, x + width, y + height);
        self.path.extend(rect.path_elements(0.1));

        let p = Point::new(x, y);
        self.last_point = p;
        self.sub_path_start = p;
    }

    pub(crate) fn close(&mut self) {
        // Avoids artifacts (issue 157), though it causes odd lines in pdftc_900k_0907.
        if !matches!(self.path.elements().last(), None | Some(PathEl::ClosePath)) {
            self.path.close_path();
            self.last_point = self.sub_path_start;
        }
    }

    pub(crate) fn set_clip(&mut self, fill_rule: FillRule) {
        self.pending_clip = Some(fill_rule);
    }

    pub(crate) fn take_clip(&mut self) -> Option<FillRule> {
        self.pending_clip.take()
    }

    pub(crate) fn clear(&mut self) {
        self.path.truncate(0);
    }

    pub(crate) fn reset(&mut self) {
        self.clear();
        self.pending_clip = None;
    }
}

pub(crate) fn paint_path<'a>(
    context: &mut Context<'a>,
    device: &mut impl Device<'a>,
    resources: &Resources<'a>,
    op: PathOp,
) {
    device.paint_path(context.path.bez_path(), op, &context.cx(resources));

    if let Some(rule) = context.path.take_clip()
        && !context.path.bez_path().elements().is_empty()
    {
        let clip = ClipPath {
            path: context.path.bez_path().clone(),
            rule,
            transform: context.ctm(),
        };
        context.push_clip(clip, resources, device);
    }

    context.path.clear();
}
