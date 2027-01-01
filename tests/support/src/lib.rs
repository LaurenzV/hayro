//! Helpers shared by the tests of the hayro crates.
//!
//! This crate must not depend on any other hayro crate, so that all of them can use it in their
//! unit tests.

mod memory;

pub use memory::check_peak_memory;

use std::collections::BTreeMap;

/// A builder for small PDF files whose objects are written out by hand.
#[derive(Debug, Clone)]
pub struct PdfBuilder {
    objects: BTreeMap<u32, Vec<u8>>,
    compressed_objects: BTreeMap<u32, (u32, u16)>,
    trailer: String,
}

impl PdfBuilder {
    /// Create a file with a catalog (object 1), a page tree (2) and an empty 100x100 page (3).
    pub fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            compressed_objects: BTreeMap::new(),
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
        self.compressed_objects.remove(&number);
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

    /// Add an object stream with the given objects, replacing any previous ones with their numbers.
    pub fn object_stream(mut self, number: u32, objects: &[(u32, &str)]) -> Self {
        let mut offsets = String::new();
        let mut bodies = String::new();

        for (index, (object_number, body)) in (0..).zip(objects) {
            offsets.push_str(&format!("{object_number} {} ", bodies.len()));
            bodies.push_str(&format!("{body} "));
            self.objects.remove(object_number);
            self.compressed_objects
                .insert(*object_number, (number, index));
        }

        self.stream(
            number,
            &format!(
                "/Type /ObjStm /N {} /First {}",
                objects.len(),
                offsets.len()
            ),
            offsets + &bodies,
        )
    }

    /// Replace the entries of the trailer, to which the size is added.
    pub fn trailer(mut self, entries: &str) -> Self {
        self.trailer = entries.to_string();
        self
    }

    /// Write the file with a cross-reference table, or a stream if there are object streams.
    pub fn build(&self) -> Vec<u8> {
        let (mut data, offsets) = self.write_objects();
        let xref_offset = data.len();

        if self.compressed_objects.is_empty() {
            self.write_xref_table(&mut data, &offsets);
        } else {
            self.write_xref_stream(&mut data, &offsets);
        }

        data.extend(format!("startxref\n{xref_offset}\n%%EOF\n").into_bytes());

        data
    }

    fn write_objects(&self) -> (Vec<u8>, BTreeMap<u32, usize>) {
        let mut data = b"%PDF-1.7\n".to_vec();
        let mut offsets = BTreeMap::new();

        for (number, body) in &self.objects {
            offsets.insert(*number, data.len());
            write_object(&mut data, *number, body);
        }

        (data, offsets)
    }

    fn write_xref_table(&self, data: &mut Vec<u8>, offsets: &BTreeMap<u32, usize>) {
        data.extend(b"xref\n0 1\n0000000000 65535 f \n");

        for (number, offset) in offsets {
            data.extend(format!("{number} 1\n{offset:010} 00000 n \n").into_bytes());
        }

        let size = self.next_number();
        data.extend(format!("trailer\n<< /Size {size} {} >>\n", self.trailer).into_bytes());
    }

    fn write_xref_stream(&self, data: &mut Vec<u8>, offsets: &BTreeMap<u32, usize>) {
        let number = self.next_number();
        let size = number + 1;
        let mut entries = Vec::new();

        for number in 0..size {
            let (kind, field_2, field_3) = if let Some(offset) = offsets.get(&number) {
                (1, *offset as u32, 0)
            } else if let Some((stream, index)) = self.compressed_objects.get(&number) {
                (2, *stream, *index)
            } else {
                (0, 0, u16::MAX)
            };

            entries.push(kind);
            entries.extend(field_2.to_be_bytes());
            entries.extend(field_3.to_be_bytes());
        }

        let mut body = format!(
            "<< /Type /XRef /Size {size} /W [1 4 2] /Length {} {} >>\nstream\n",
            entries.len(),
            self.trailer
        )
        .into_bytes();
        body.extend(entries);
        body.extend(b"\nendstream");
        write_object(data, number, &body);
    }

    fn next_number(&self) -> u32 {
        let numbers = self.objects.keys().chain(self.compressed_objects.keys());

        numbers.max().map_or(1, |number| number + 1)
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
