use crate::harness::runner::Test;
use crate::harness::snapshot::{Suite, check};
use crate::render::{render_pdf, snapshot_test, store};
use hayro::RenderSettings;
use hayro_syntax::Pdf;
use hayro_write::ExtractionQuery;
use pdf_writer::{Content, Finish, Name, Rect, Ref};

#[rustfmt::skip]
const PAGE_TESTS: &[WriteTest] = &[
    entry("write_page_basic_1", "pdfs/custom/clip_path_evenodd.pdf", &[0]),
    entry("write_page_basic_2", "pdfs/custom/integration_coat_of_arms.pdf", &[0]),
    entry("write_page_basic_with_xobject", "pdfs/custom/xobject_1.pdf", &[0]),
    entry("write_page_basic_with_text", "pdfs/custom/pdftc_900k_0156_page_2.pdf", &[0]),
    entry("write_page_with_shading", "downloads/pdfbox/1915_17.pdf", &[0])
        .with_snapshot("write_page_shading"),
    entry("write_page_duplicated_page", "pdfs/custom/integration_diagram.pdf", &[0, 0]),
    entry("write_page_mediabox_1", "pdfs/custom/page_media_box_bottom_left.pdf", &[0]),
    entry("write_page_rotation", "pdfs/custom/page_rotation_270.pdf", &[0]),
    entry("write_page_multiple_pages_1", "downloads/pdfbox/1772.pdf", &[0, 2, 1, 6, 8, 0]),
    entry("write_page_multiple_pages_2", "downloads/pdfbox/2191.pdf", &[0, 1, 7]),
    entry("write_page_missing_ref", "downloads/pdfbox/5992_1.pdf", &[0]),
    entry("write_page_with_inherited_resources_1", "downloads/pdfbox/5910.pdf", &[0])
        .with_snapshot("write_page_with_inherited_resource"),
    entry("write_page_with_inherited_resources_2", "downloads/pdfjs/issue17065.pdf", &[0]),
    entry("write_page_with_encryption_1", "downloads/custom/issue10_1.pdf", &[0]),
    entry("write_page_with_properties", "downloads/pdfbox/3754.pdf", &[0]),
];

#[rustfmt::skip]
const XOBJECT_TESTS: &[WriteTest] = &[
    entry("write_xobject_basic_1", "pdfs/custom/clip_path_evenodd.pdf", &[0]),
    entry("write_xobject_basic_2", "pdfs/custom/integration_coat_of_arms.pdf", &[0]),
    entry("write_xobject_mediabox_1", "pdfs/custom/page_media_box_bottom_left.pdf", &[0]),
    entry("write_xobject_mediabox_2", "pdfs/custom/page_media_box_top_left.pdf", &[0]),
    entry("write_xobject_mediabox_3", "pdfs/custom/page_media_box_zoomed_out.pdf", &[0]),
    entry("write_xobject_rotation_none", "pdfs/custom/page_rotation_none.pdf", &[0]),
    entry("write_xobject_rotation_90", "pdfs/custom/page_rotation_90.pdf", &[0]),
    entry("write_xobject_rotation_180", "pdfs/custom/page_rotation_180.pdf", &[0]),
    entry("write_xobject_rotation_270", "pdfs/custom/page_rotation_270.pdf", &[0]),
    entry("write_xobject_rotation_and_cropbox", "downloads/pdfbox/1697.pdf", &[0]),
    entry("write_xobject_contents_array", "downloads/pdfbox/1084.pdf", &[0]),
];

pub(crate) fn tests() -> Vec<Test> {
    [
        (PAGE_TESTS, extract_pages_to_pdf as Extract),
        (XOBJECT_TESTS, extract_pages_as_xobject_to_pdf),
    ]
    .into_iter()
    .flat_map(|(tests, extract)| tests.iter().map(move |test| snapshot(test, extract)))
    .collect()
}

struct WriteTest {
    name: &'static str,
    snapshot: &'static str,
    file: &'static str,
    pages: &'static [usize],
}

type Extract = fn(&Pdf, &[usize]) -> Vec<u8>;

impl WriteTest {
    const fn with_snapshot(self, snapshot: &'static str) -> Self {
        Self { snapshot, ..self }
    }
}

const fn entry(name: &'static str, file: &'static str, pages: &'static [usize]) -> WriteTest {
    WriteTest {
        name,
        snapshot: name,
        file,
        pages,
    }
}

fn snapshot(test: &'static WriteTest, extract: Extract) -> Test {
    snapshot_test(
        format!("write::{}", test.name),
        test.file,
        "",
        move |hayro_pdf| {
            let buf = extract(hayro_pdf, test.pages);

            store(&format!("{}.pdf", test.snapshot), || buf.clone());

            let pdf = Pdf::new(buf).unwrap();
            let rendered = render_pdf(&pdf, test.snapshot, &RenderSettings::default(), None);
            check(Suite::Write, "custom", test.snapshot, rendered, 0)
        },
    )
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
