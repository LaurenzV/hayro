use crate::harness::manifest::entries;
use crate::harness::runner::Test;
use crate::harness::snapshot::{Suite, check};
use crate::{interpreter_settings, render_svg, snapshot_test, svg_render_settings};

pub(crate) fn tests() -> Vec<Test> {
    entries()
        .iter()
        .filter(|entry| entry.svg && !entry.ignore)
        .map(|entry| {
            let name = format!("svg::{}", entry.name);
            snapshot_test(name, &entry.file, &entry.password, move |pdf| {
                let pages = render_svg(
                    pdf,
                    &entry.name,
                    interpreter_settings(),
                    svg_render_settings(),
                    entry.range.clone(),
                );
                check(
                    Suite::Svg,
                    entry.kind,
                    &entry.stem,
                    pages,
                    entry.max_diff_pixels,
                )
            })
        })
        .collect()
}
