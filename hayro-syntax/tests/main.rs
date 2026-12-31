//! Loads PDFs and reads their objects with the public API of `hayro-syntax`.

mod concurrency;
mod encryption;
mod filter;
mod load;
mod objects;
mod page_tree;
mod stream;

use hayro_syntax::object::{Dict, ObjectIdentifier};
use hayro_syntax::{LoadPdfError, Pdf};

fn load(data: impl Into<Vec<u8>>) -> Pdf {
    Pdf::new(data.into()).unwrap()
}

fn load_error(data: impl Into<Vec<u8>>) -> LoadPdfError {
    Pdf::new(data.into()).err().unwrap()
}

fn id(number: u32) -> ObjectIdentifier {
    ObjectIdentifier::new(number, 0)
}

fn rfind(data: &[u8], needle: &[u8]) -> usize {
    data.windows(needle.len())
        .rposition(|bytes| bytes == needle)
        .unwrap()
}

fn value(pdf: &Pdf, number: u32) -> Option<u32> {
    pdf.xref().get::<Dict<'_>>(id(number))?.get(b"V")
}
