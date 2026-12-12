use hayro_syntax::content::ops::{LineCap, LineJoin, Transform};
use hayro_syntax::object::Array;
use smallvec::SmallVec;

pub(crate) fn convert_transform(t: Transform) -> kurbo::Affine {
    kurbo::Affine::new([
        t.0.as_f64(),
        t.1.as_f64(),
        t.2.as_f64(),
        t.3.as_f64(),
        t.4.as_f64(),
        t.5.as_f64(),
    ])
}

pub(crate) fn convert_line_cap(lc: LineCap) -> kurbo::Cap {
    match lc.0.as_i64() {
        0 => kurbo::Cap::Butt,
        1 => kurbo::Cap::Round,
        2 => kurbo::Cap::Square,
        _ => kurbo::Cap::Butt,
    }
}

pub(crate) fn convert_line_join(lc: LineJoin) -> kurbo::Join {
    match lc.0.as_i64() {
        0 => kurbo::Join::Miter,
        1 => kurbo::Join::Round,
        2 => kurbo::Join::Bevel,
        _ => kurbo::Join::Miter,
    }
}

pub(crate) fn convert_dash_array(array: &Array<'_>) -> SmallVec<[f32; 4]> {
    let mut dashes: SmallVec<[f32; 4]> = array.iter::<f32>().collect();

    if dashes.iter().any(|n| *n < 0.0) {
        dashes.clear();
    }

    // kurbo apparently cannot properly deal with offsets that are exactly 0.
    for n in &mut dashes {
        if *n == 0.0 {
            *n = 0.01;
        }
    }

    dashes
}
