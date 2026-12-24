//! Extracts pages with the public API of `hayro-write` and checks the objects that are written.

mod page;
mod x_object;

use hayro_write::hayro_syntax::Pdf;
use hayro_write::hayro_syntax::object::ObjectIdentifier;
use hayro_write::pdf_writer::{self, Ref};
use hayro_write::{ChunkSettings, ExtractionQuery};

fn extract(data: Vec<u8>, queries: &[ExtractionQuery]) -> (Pdf, Vec<ObjectIdentifier>) {
    let mut next_ref = Ref::new(1);
    let catalog = next_ref.bump();
    let extracted = hayro_write::extract(
        &Pdf::new(data).unwrap(),
        &mut || next_ref.bump(),
        ChunkSettings::default(),
        queries,
    )
    .unwrap();

    let mut pdf = pdf_writer::Pdf::new();
    pdf.catalog(catalog).pages(extracted.page_tree_parent_ref);
    pdf.pages(extracted.page_tree_parent_ref)
        .kids(extracted.root_refs.iter().copied())
        .count(extracted.root_refs.len() as i32);

    pdf.extend(&extracted.chunk);
    let ids = extracted
        .root_refs
        .iter()
        .map(|root| ObjectIdentifier::new(root.get().unsigned_abs(), 0))
        .collect();

    (Pdf::new(pdf.finish()).unwrap(), ids)
}
