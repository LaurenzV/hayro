use crate::WORKSPACE_PATH;
use crate::harness::runner::{Outcome, Test};
use crate::render::{read, render_pages};
use hayro::RenderSettings;
use hayro::hayro_interpret::InterpreterSettings;
use hayro_syntax::Pdf;

const INVALID_PDFS: &[&str] = &[
    "issue1051",
    "issue154",
    "issue180",
    "issue203",
    "issue205",
    "issue206",
    "issue207",
    "issue208",
    "issue222",
    "issue224",
    "issue234",
    "issue256",
    "issue323",
    "issue324",
    "issue325",
    "issue351",
    "issue352",
    "issue372",
    "issue389",
    "issue390",
    "issue409",
    "issue538",
    "issue54",
    "issue56",
    "issue61",
    "issue68",
    "issue680",
    "issue682",
    "issue716",
];

pub(crate) fn tests() -> Vec<Test> {
    let dir = WORKSPACE_PATH.join("pdfs/load");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("couldn't read {}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();

    files
        .into_iter()
        .map(|path| {
            let stem = path
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .replace(['-', '.'], "_");

            let file = path
                .strip_prefix(&*WORKSPACE_PATH)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();

            Test::new(format!("load::{stem}"), vec![file.clone()], move || {
                load_and_render_pdf(&stem, &read(&file));
                Outcome::Passed
            })
        })
        .collect()
}

fn load_and_render_pdf(name: &str, file: &[u8]) {
    let pdf = Pdf::new(file.to_vec());
    assert_eq!(pdf.is_err(), INVALID_PDFS.contains(&name));

    if let Ok(pdf) = pdf {
        let _pixmaps = render_pages(
            &pdf,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            None,
        );
    }
}
