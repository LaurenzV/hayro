use crate::harness::manifest::entries;
use crate::harness::runner::Test;
use crate::harness::snapshot::{Suite, check};
use crate::{interpreter_settings, render_pdf, snapshot_test};
use hayro::RenderSettings;

pub(crate) fn tests() -> (Vec<Test>, Vec<String>) {
    let mut tests = vec![];
    let mut ignored = vec![];

    for entry in entries() {
        let name = format!("raster::{}", entry.name);
        if entry.ignore {
            ignored.push(name);
            continue;
        }

        tests.push(snapshot_test(
            name,
            &entry.file,
            &entry.password,
            move |pdf| {
                let pages = render_pdf(
                    pdf,
                    &entry.name,
                    interpreter_settings(),
                    &RenderSettings {
                        aliasing_threshold: entry.aliasing_threshold,
                        ..Default::default()
                    },
                    entry.range.clone(),
                );
                check(
                    Suite::Raster,
                    entry.kind,
                    &entry.stem,
                    pages,
                    entry.max_diff_pixels,
                )
            },
        ));
    }

    (tests, ignored)
}
