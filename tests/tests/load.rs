use crate::WORKSPACE_PATH;
use crate::harness::runner::{Outcome, Test};
use crate::render::{read, render_pages};
use hayro::RenderSettings;
use hayro::hayro_interpret::InterpreterSettings;
use hayro_jpeg2000::{DecodeSettings, Image};
use hayro_syntax::Pdf;

const INVALID_PDFS: &[&str] = &[
    "issue1051",
    "issue154",
    "issue156",
    "issue180",
    "issue202",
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
    "issue472",
    "issue506",
    "issue513",
    "issue515",
    "issue520",
    "issue538",
    "issue54",
    "issue56",
    "issue563",
    "issue564",
    "issue577",
    "issue578",
    "issue61",
    "issue645",
    "issue676",
    "issue677",
    "issue678",
    "issue679",
    "issue68",
    "issue680",
    "issue681",
    "issue682",
    "issue683",
    "issue684",
    "issue705",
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
        .filter_map(|path| {
            let loader: fn(&str, &[u8]) = match path.extension()?.to_str()? {
                "pdf" => load_and_render_pdf,
                "jb2" => load_jbig2,
                "jp2" => load_jpeg2000,
                _ => return None,
            };

            let stem = path.file_stem()?.to_str()?.replace(['-', '.'], "_");
            let file = path
                .strip_prefix(&*WORKSPACE_PATH)
                .ok()?
                .to_str()?
                .to_string();

            Some(Test::new(
                format!("load::{stem}"),
                vec![file.clone()],
                move || {
                    loader(&stem, &read(&file));
                    Outcome::Passed
                },
            ))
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

fn load_jbig2(_: &str, file: &[u8]) {
    if let Ok(file) = hayro_jbig2::File::new(file, &hayro_jbig2::DecodeSettings::default()) {
        for page in file.pages() {
            let _ = page.decode();
        }
    }
}

fn load_jpeg2000(_: &str, file: &[u8]) {
    use image::ImageDecoder;

    let settings = DecodeSettings::default();
    if let Ok(image) = Image::new(file, &settings) {
        let mut buf = vec![0_u8; image.total_bytes() as usize];
        let _ = image.read_image(&mut buf);
    }
}
