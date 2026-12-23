//! Helpers shared by the tests of the hayro crates.
//!
//! This crate must not depend on any other hayro crate, so that all of them can use it in their
//! unit tests.

use std::collections::BTreeMap;

/// A builder for small PDF files whose objects are written out by hand.
#[derive(Debug, Clone)]
pub struct PdfBuilder {
    objects: BTreeMap<u32, Vec<u8>>,
    trailer: String,
}

impl PdfBuilder {
    /// Create a file with a catalog (object 1), a page tree (2) and an empty 100x100 page (3).
    pub fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            trailer: "/Root 1 0 R".to_string(),
        }
        .catalog("")
        .object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .page("/MediaBox [0 0 100 100]")
    }

    /// Create a file with a 100x100 page (object 3) that has the given content stream (4).
    pub fn with_content(content: impl AsRef<[u8]>, resources: &str) -> Self {
        Self::new()
            .page(&format!(
                "/MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >>"
            ))
            .stream(4, "", content)
    }

    /// Replace the entries of the catalog, to which its type and the page tree are added.
    pub fn catalog(self, entries: &str) -> Self {
        self.object(1, format!("<< /Type /Catalog /Pages 2 0 R {entries} >>"))
    }

    /// Replace the entries of the page, to which its type and parent are added.
    pub fn page(self, entries: &str) -> Self {
        self.object(3, format!("<< /Type /Page /Parent 2 0 R {entries} >>"))
    }

    /// Add an object, replacing any previous one with the same number.
    pub fn object(mut self, number: u32, body: impl AsRef<[u8]>) -> Self {
        self.objects.insert(number, body.as_ref().to_vec());
        self
    }

    /// Add a stream object with the given dictionary entries, to which the length is added.
    pub fn stream(self, number: u32, entries: &str, data: impl AsRef<[u8]>) -> Self {
        let data = data.as_ref();
        let mut body = format!("<< {entries} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend(data);
        body.extend(b"\nendstream");

        self.object(number, body)
    }

    /// Replace the entries of the trailer, to which the size is added.
    pub fn trailer(mut self, entries: &str) -> Self {
        self.trailer = entries.to_string();
        self
    }

    /// Write the file with a cross-reference table.
    pub fn build(&self) -> Vec<u8> {
        let mut data = b"%PDF-1.7\n".to_vec();
        let mut xref = "xref\n0 1\n0000000000 65535 f \n".to_string();

        for (number, body) in &self.objects {
            xref.push_str(&format!("{number} 1\n{:010} 00000 n \n", data.len()));
            write_object(&mut data, *number, body);
        }

        let xref_offset = data.len();
        let size = self.objects.keys().max().map_or(1, |number| number + 1);
        data.extend(
            format!(
                "{xref}trailer\n<< /Size {size} {} >>\nstartxref\n{xref_offset}\n%%EOF\n",
                self.trailer
            )
            .into_bytes(),
        );

        data
    }
}

impl Default for PdfBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Read `tests/pdfs/<name>.pdf` of the crate whose tests are running.
pub fn read_pdf(name: &str) -> Vec<u8> {
    let path = format!("tests/pdfs/{name}.pdf");

    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"))
}

fn write_object(data: &mut Vec<u8>, number: u32, body: &[u8]) {
    data.extend(format!("{number} 0 obj\n").into_bytes());
    data.extend(body);
    data.extend(b"\nendobj\n");
}
