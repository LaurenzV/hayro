use crate::WORKSPACE_PATH;
use crate::harness::runner::{Outcome, Test};
use crate::render::{load_pdf, read, render_pages};
use hayro::RenderSettings;
use hayro::hayro_interpret::InterpreterSettings;
use hayro_jpeg2000::{DecodeSettings, Image};
use hayro_syntax::metadata::Metadata;
use hayro_syntax::object::{DateTime, Dict, ObjectIdentifier, Stream};
use hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use std::sync::Barrier;

const INVALID_PDFS: &[&str] = &[
    "encrypted_oob_length",
    "issue1051",
    "issue152",
    "issue154",
    "issue156",
    "issue178",
    "issue180",
    "issue182",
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
    "issue273_180b",
    "issue323",
    "issue324",
    "issue325",
    "issue351",
    "issue352",
    "issue372",
    "issue388",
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
    "issue55",
    "issue56",
    "issue563",
    "issue564",
    "issue577",
    "issue578",
    "issue61",
    "issue63",
    "issue645",
    "issue675",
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
    "nested_object_streams",
];

pub(crate) fn tests() -> Vec<Test> {
    let dir = WORKSPACE_PATH.join("pdfs/load");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("couldn't read {}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();

    let files = files.into_iter().filter_map(|path| {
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
    });

    let units: [(&str, fn()); 7] = [
        ("load::metadata_in_object_stream", metadata_in_object_stream),
        (
            "load::concurrent_object_stream_resolution",
            concurrent_object_stream_resolution,
        ),
        (
            "load::concurrent_xref_repair_does_not_panic",
            concurrent_xref_repair_does_not_panic,
        ),
        (
            "load::concurrent_xref_repair_retries_original_entries",
            concurrent_xref_repair_retries_original_entries,
        ),
        ("load::jbig2_globals_chain", jbig2_globals_chain),
        ("load::encrypted_unknown_cfm", encrypted_unknown_cfm),
        (
            "load::encrypted_no_metadata_encryption",
            encrypted_no_metadata_encryption,
        ),
    ];

    files
        .chain(units.map(|(name, run)| Test::unit(name, run)))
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

fn metadata_in_object_stream() {
    let pdf = load_pdf("pdfs/custom/metadata_in_object_stream_encrypted.pdf");

    let expected = Metadata {
        creation_date: Some(DateTime {
            year: 2025,
            month: 10,
            day: 26,
            hour: 16,
            minute: 24,
            second: 17,
            utc_offset_hour: 1,
            utc_offset_minute: 0,
        }),
        modification_date: Some(DateTime {
            year: 2025,
            month: 10,
            day: 26,
            hour: 16,
            minute: 33,
            second: 30,
            utc_offset_hour: 1,
            utc_offset_minute: 0,
        }),
        title: Some(Box::from(b"Encrypted Metadata".as_slice())),
        author: Some(Box::from(b"Max Mustermann".as_slice())),
        subject: None,
        keywords: None,
        creator: Some(Box::from(b"Typst 0.14.0".as_slice())),
        producer: None,
    };

    assert_eq!(pdf.metadata(), expected);
}

fn concurrent_object_stream_resolution() {
    let data = &read("pdfs/load/concurrent_object_streams.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();

        run_concurrently(|thread| {
            for offset in 0..24 {
                let number = 6 + (thread * 12 + offset) % 24;
                let value = pdf
                    .xref()
                    .get::<Dict<'_>>(ObjectIdentifier::new(number, 0))
                    .and_then(|dict| dict.get::<u32>(b"V"));
                assert_eq!(value, Some(100 + number));
            }
        });
    }
}

fn concurrent_xref_repair_does_not_panic() {
    let data = &read("pdfs/load/concurrent_xref_repair.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();

        run_concurrently(|thread| {
            if thread % 2 == 0 {
                let _ = pdf
                    .xref()
                    .get::<Dict<'_>>(ObjectIdentifier::new(3 + thread, 0));
            } else {
                assert!(pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).is_some());
            }
        });

        let value = pdf
            .xref()
            .get::<Dict<'_>>(ObjectIdentifier::new(3, 0))
            .and_then(|dict| dict.get::<u32>(b"V"));
        assert_eq!(value, Some(103));
    }
}

fn concurrent_xref_repair_retries_original_entries() {
    let data = &read("pdfs/load/concurrent_xref_repair.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();

        run_concurrently(|thread| {
            for offset in 0..8 {
                let number = 3 + (thread + offset) % 8;
                let value = pdf
                    .xref()
                    .get::<Dict<'_>>(ObjectIdentifier::new(number, 0))
                    .and_then(|dict| dict.get::<u32>(b"V"));
                assert_eq!(value, Some(100 + number));
            }
        });
    }
}

fn run_concurrently(f: impl Fn(u32) + Sync) {
    let barrier = Barrier::new(8);

    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|thread| {
                let (f, barrier) = (&f, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    f(thread);
                })
            })
            .collect();

        for handle in handles {
            if let Err(payload) = handle.join() {
                std::panic::resume_unwind(payload);
            }
        }
    });
}

fn jbig2_globals_chain() {
    use pdf_writer::{Filter, Name, Pdf as PdfWriter, Rect, Ref};

    let length = 100_000;
    let mut writer = PdfWriter::new();
    writer.catalog(Ref::new(1)).pages(Ref::new(2));
    let page = Ref::new(length + 4);
    writer.pages(Ref::new(2)).kids([page]).count(1);
    writer
        .page(page)
        .parent(Ref::new(2))
        .media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
    for index in 3..length + 3 {
        let mut stream = writer.stream(Ref::new(index), &[]);
        stream.filter(Filter::Jbig2Decode);
        stream
            .decode_parms()
            .pair(Name(b"JBIG2Globals"), Ref::new(index + 1));
    }
    writer.stream(Ref::new(length + 3), &[]);
    let pdf = Pdf::new(writer.finish()).unwrap();

    let stream = pdf
        .xref()
        .get::<Stream<'_>>(ObjectIdentifier::new(3, 0))
        .unwrap();
    let _ = stream.decoded();
}

fn encrypted_unknown_cfm() {
    let file = read("pdfs/custom/encrypted_unknown_cfm.pdf");

    assert!(matches!(
        Pdf::new(file),
        Err(LoadPdfError::Decryption(
            DecryptionError::UnsupportedAlgorithm
        ))
    ));
}

fn encrypted_no_metadata_encryption() {
    let pdf = load_pdf("pdfs/custom/encrypted_no_metadata_encryption.pdf");
    let stream = pdf
        .xref()
        .get::<Stream<'_>>(ObjectIdentifier::new(6, 0))
        .unwrap();

    assert!(stream.decoded().unwrap().starts_with(b"<?xpacket begin="));
}

#[expect(dead_code)]
fn load_errors_are_exhaustive(error: &LoadPdfError) {
    match error {
        LoadPdfError::Decryption(d) => match d {
            DecryptionError::PasswordProtected => {}
            DecryptionError::InvalidEncryption => {}
            DecryptionError::UnsupportedAlgorithm => {}
        },
        LoadPdfError::Invalid => {}
    }
}
