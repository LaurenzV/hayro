use crate::harness::assets::FALLBACK_FONTS;
use crate::harness::runner::{Outcome, Test};
use crate::harness::snapshot::{Suite, check};
use crate::{interpreter_settings, load_pdf, render_pdf, try_load_pdf};
use hayro::RenderSettings;
use hayro_syntax::object::dict::keys::{DECODE_PARMS, FILTER, GROUP};
use hayro_syntax::object::{Dict, Stream};
use hayro_syntax::{Filter, Pdf};
use hayro_write::ExtractionQuery;
use pdf_writer::{Content, Finish, Name, Rect, Ref};

const TESTS: &[WriteTest] = &[
    (
        "write_page_basic_1",
        "write_page_basic_1",
        "pdfs/custom/clip_path_evenodd.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_basic_2",
        "write_page_basic_2",
        "pdfs/custom/integration_coat_of_arms.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_basic_with_xobject",
        "write_page_basic_with_xobject",
        "pdfs/custom/xobject_1.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_basic_with_text",
        "write_page_basic_with_text",
        "pdfs/custom/pdftc_900k_0156_page_2.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_with_shading",
        "write_page_shading",
        "downloads/pdfbox/1915_17.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_duplicated_page",
        "write_page_duplicated_page",
        "pdfs/custom/integration_diagram.pdf",
        &[0, 0],
        Kind::Page,
    ),
    (
        "write_page_mediabox_1",
        "write_page_mediabox_1",
        "pdfs/custom/page_media_box_bottom_left.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_rotation",
        "write_page_rotation",
        "pdfs/custom/page_rotation_270.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_multiple_pages_1",
        "write_page_multiple_pages_1",
        "downloads/pdfbox/1772.pdf",
        &[0, 2, 1, 6, 8, 0],
        Kind::Page,
    ),
    (
        "write_page_multiple_pages_2",
        "write_page_multiple_pages_2",
        "downloads/pdfbox/2191.pdf",
        &[0, 1, 7],
        Kind::Page,
    ),
    (
        "write_page_missing_ref",
        "write_page_missing_ref",
        "downloads/pdfbox/5992_1.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_with_inherited_resources_1",
        "write_page_with_inherited_resource",
        "downloads/pdfbox/5910.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_with_inherited_resources_2",
        "write_page_with_inherited_resources_2",
        "downloads/pdfjs/issue17065.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_with_encryption_1",
        "write_page_with_encryption_1",
        "downloads/custom/issue10_1.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_page_with_properties",
        "write_page_with_properties",
        "downloads/pdfbox/3754.pdf",
        &[0],
        Kind::Page,
    ),
    (
        "write_xobject_basic_1",
        "write_xobject_basic_1",
        "pdfs/custom/clip_path_evenodd.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_basic_2",
        "write_xobject_basic_2",
        "pdfs/custom/integration_coat_of_arms.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_mediabox_1",
        "write_xobject_mediabox_1",
        "pdfs/custom/page_media_box_bottom_left.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_mediabox_2",
        "write_xobject_mediabox_2",
        "pdfs/custom/page_media_box_top_left.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_mediabox_3",
        "write_xobject_mediabox_3",
        "pdfs/custom/page_media_box_zoomed_out.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_rotation_none",
        "write_xobject_rotation_none",
        "pdfs/custom/page_rotation_none.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_rotation_90",
        "write_xobject_rotation_90",
        "pdfs/custom/page_rotation_90.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_rotation_180",
        "write_xobject_rotation_180",
        "pdfs/custom/page_rotation_180.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_rotation_270",
        "write_xobject_rotation_270",
        "pdfs/custom/page_rotation_270.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_rotation_and_cropbox",
        "write_xobject_rotation_and_cropbox",
        "downloads/pdfbox/1697.pdf",
        &[0],
        Kind::XObject,
    ),
    (
        "write_xobject_contents_array",
        "write_xobject_contents_array",
        "downloads/pdfbox/1084.pdf",
        &[0],
        Kind::XObject,
    ),
];

pub(crate) fn tests() -> Vec<Test> {
    let snapshots = TESTS.iter().map(|&(name, snapshot, file, pages, kind)| {
        let mut files = vec![file.to_string()];
        files.extend(FALLBACK_FONTS.map(String::from));

        Test::new(format!("write::{name}"), files, move || {
            let hayro_pdf = match try_load_pdf(file, "") {
                Ok(pdf) => pdf,
                Err(err) => return Outcome::Failed(err),
            };
            let buf = match kind {
                Kind::Page => extract_pages_to_pdf(&hayro_pdf, pages),
                Kind::XObject => extract_pages_as_xobject_to_pdf(&hayro_pdf, pages),
            };

            if crate::harness::args::args().store {
                let dir = crate::WORKSPACE_PATH.join("store");
                let _ = std::fs::create_dir_all(&dir);
                std::fs::write(dir.join(format!("{snapshot}.pdf")), &buf).unwrap();
            }

            let pdf = Pdf::new(buf).unwrap();
            let rendered = render_pdf(
                &pdf,
                snapshot,
                interpreter_settings(),
                &RenderSettings::default(),
                None,
            );
            check(Suite::Write, "custom", snapshot, rendered, 0)
        })
    });

    let units: [(&str, fn()); 5] = [
        (
            "write::dont_cache_page_references",
            dont_cache_page_references,
        ),
        (
            "write::write_xobject_does_not_synthesize_group",
            write_xobject_does_not_synthesize_group,
        ),
        (
            "write::write_xobject_preserves_page_group",
            write_xobject_preserves_page_group,
        ),
        ("write::write_null_objects", write_null_objects),
        (
            "write::write_without_crypt_filters",
            write_without_crypt_filters,
        ),
    ];

    snapshots
        .chain(units.map(|(name, run)| Test::unit(name, run)))
        .collect()
}

type WriteTest = (
    &'static str,
    &'static str,
    &'static str,
    &'static [usize],
    Kind,
);

#[derive(Clone, Copy)]
enum Kind {
    Page,
    XObject,
}

fn dont_cache_page_references() {
    let hayro_pdf = load_pdf("pdfs/custom/clip_path_evenodd.pdf");
    let mut next_ref = Ref::new(1);
    let extracted = hayro_write::extract(
        &hayro_pdf,
        &mut || next_ref.bump(),
        hayro_write::ChunkSettings::default(),
        &[ExtractionQuery::Page(0), ExtractionQuery::Page(0)],
    )
    .unwrap();

    assert_ne!(extracted.root_refs[0], extracted.root_refs[1]);
}

fn write_xobject_does_not_synthesize_group() {
    let hayro_pdf = load_pdf("pdfs/custom/clip_path_evenodd.pdf");
    let extracted = extract_pages_as_xobject_to_pdf(&hayro_pdf, &[0]);
    let rewritten = Pdf::new(extracted).unwrap();
    let page = &rewritten.pages()[0];
    let x_object = page.resources().x_objects.get::<Stream<'_>>("O1").unwrap();

    assert!(x_object.dict().get::<Dict<'_>>(GROUP).is_none());
}

fn write_xobject_preserves_page_group() {
    let hayro_pdf = load_pdf("pdfs/custom/shading_operator_2.pdf");
    let extracted = extract_pages_as_xobject_to_pdf(&hayro_pdf, &[0]);
    let rewritten = Pdf::new(extracted).unwrap();
    let page = &rewritten.pages()[0];
    let x_object = page.resources().x_objects.get::<Stream<'_>>("O1").unwrap();
    let group = x_object.dict().get::<Dict<'_>>(GROUP).unwrap();

    assert_eq!(
        group
            .get::<hayro_syntax::object::Name<'_>>("Type")
            .unwrap()
            .as_ref(),
        b"Group"
    );
    assert_eq!(
        group
            .get::<hayro_syntax::object::Name<'_>>("S")
            .unwrap()
            .as_ref(),
        b"Transparency"
    );
    assert_eq!(group.get::<bool>(b"I"), Some(true));
    assert_eq!(
        group
            .get::<hayro_syntax::object::Name<'_>>("CS")
            .unwrap()
            .as_ref(),
        b"DeviceRGB"
    );
}

fn write_null_objects() {
    let hayro_pdf = load_pdf("pdfs/other/issue188.pdf");
    let extracted = extract_pages_to_pdf(&hayro_pdf, &[0]);

    let reread = Pdf::new(extracted).unwrap();
    let dict = reread.pages()[0]
        .raw()
        .get::<hayro_syntax::object::Dict>("Resources")
        .unwrap()
        .get::<hayro_syntax::object::Dict>("Font")
        .unwrap();
    let data = dict.data();

    assert_eq!(data, b"<<\n      /F1 5 0 R\n      /F2 null\n    >>");
}

fn write_without_crypt_filters() {
    let hayro_pdf = load_pdf("pdfs/custom/encrypted_crypt_filter_streams.pdf");
    let extracted = extract_pages_to_pdf(&hayro_pdf, &[0]);
    let rewritten = Pdf::new(extracted).unwrap();
    let page = &rewritten.pages()[0];

    let flate = page.resources().x_objects.get::<Stream<'_>>("A").unwrap();
    assert_eq!(flate.filters().as_slice(), [Filter::FlateDecode]);
    assert_eq!(
        flate.decoded().unwrap().as_ref(),
        b"0.9 0.5 0 rg 30 25 60 60 re f"
    );

    let rc4 = page.resources().x_objects.get::<Stream<'_>>("B").unwrap();
    assert!(!rc4.dict().contains_key(FILTER));
    assert!(!rc4.dict().contains_key(DECODE_PARMS));
    assert_eq!(
        rc4.decoded().unwrap().as_ref(),
        b"0.6 0 0.6 rg 150 25 60 60 re f"
    );
}

fn extract_pages_to_pdf(hayro_pdf: &Pdf, page_indices: &[usize]) -> Vec<u8> {
    let mut pdf = pdf_writer::Pdf::new();
    let mut next_ref = Ref::new(1);
    let requests = page_indices
        .iter()
        .map(|i| ExtractionQuery::Page(*i))
        .collect::<Vec<_>>();

    let catalog_id = next_ref.bump();

    let extracted = hayro_write::extract(
        hayro_pdf,
        &mut || next_ref.bump(),
        hayro_write::ChunkSettings::default(),
        &requests,
    )
    .unwrap();
    pdf.catalog(catalog_id)
        .pages(extracted.page_tree_parent_ref);
    let count = extracted.root_refs.len();
    pdf.pages(extracted.page_tree_parent_ref)
        .kids(extracted.root_refs.iter().copied())
        .count(count as i32);
    pdf.extend(&extracted.chunk);

    pdf.finish()
}

fn extract_pages_as_xobject_to_pdf(hayro_pdf: &Pdf, page_indices: &[usize]) -> Vec<u8> {
    let hayro_pages = hayro_pdf.pages();
    let page_list = hayro_pages.as_ref();

    let mut pdf = pdf_writer::Pdf::new();
    let mut next_ref = Ref::new(1);

    let catalog_id = next_ref.bump();
    let requests = page_indices
        .iter()
        .map(|i| ExtractionQuery::XObject(*i))
        .collect::<Vec<_>>();

    let extracted = hayro_write::extract(
        hayro_pdf,
        &mut || next_ref.bump(),
        hayro_write::ChunkSettings::default(),
        &requests,
    )
    .unwrap();

    pdf.catalog(catalog_id)
        .pages(extracted.page_tree_parent_ref);
    let mut page_refs = vec![];

    for (x_object_ref, page_idx) in extracted.root_refs.iter().zip(page_indices) {
        let page = &page_list[*page_idx];
        let render_dimensions = page.render_dimensions();

        let mut content = Content::new();
        content.x_object(Name(b"O1"));

        let finished = content.finish();

        let page_id = next_ref.bump();
        let stream_id = next_ref.bump();
        page_refs.push(page_id);

        let mut page = pdf.page(page_id);
        page.resources()
            .x_objects()
            .pair(Name(b"O1"), *x_object_ref);
        page.media_box(Rect::new(
            0.0,
            0.0,
            render_dimensions.0,
            render_dimensions.1,
        ));
        page.parent(extracted.page_tree_parent_ref);
        page.contents(stream_id);
        page.finish();

        pdf.stream(stream_id, finished.as_slice());
    }

    let count = extracted.root_refs.len();
    pdf.pages(extracted.page_tree_parent_ref)
        .kids(page_refs)
        .count(count as i32);
    pdf.extend(&extracted.chunk);

    pdf.finish()
}
