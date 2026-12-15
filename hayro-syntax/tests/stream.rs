//! Reading PDFs from a byte stream.

use hayro_syntax::{ByteStream, Pdf, PdfData};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Default)]
struct Stats {
    read: AtomicUsize,
    fail: AtomicBool,
}

struct Counted(Vec<u8>, Arc<Stats>);

impl ByteStream for Counted {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn read_at(&self, offset: usize, buf: &mut [u8]) -> bool {
        if self.1.fail.load(Ordering::Relaxed) {
            return false;
        }

        self.1.read.fetch_add(buf.len(), Ordering::Relaxed);
        buf.copy_from_slice(&self.0[offset..][..buf.len()]);
        true
    }
}

fn open(data: &[u8]) -> (Option<Pdf>, Arc<Stats>) {
    let stats = Arc::new(Stats::default());
    let stream = Counted(data.to_vec(), stats.clone());

    (Pdf::new(PdfData::from_stream(stream)).ok(), stats)
}

const IMAGE: usize = 100_000;

/// Pages whose content streams are `IMAGE` bytes long, each before its page object.
fn large(pages: usize) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    let mut object = |out: &mut Vec<u8>, id: usize, body: &[u8]| {
        offsets.push((id, out.len()));
        out.extend(format!("{id} 0 obj\n").bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    };

    for i in 0..pages {
        let mut body = format!("<</Length {IMAGE}>>\nstream\n").into_bytes();
        body.extend(vec![b'0' + (i % 10) as u8; IMAGE]);
        body.extend(b"\nendstream");
        object(&mut out, 3 + 2 * i, &body);
        let page = format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 {} 100]/Contents {} 0 R>>",
            i + 1,
            3 + 2 * i
        );
        object(&mut out, 4 + 2 * i, page.as_bytes());
    }

    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
    object(&mut out, 1, b"<</Type/Catalog/Pages 2 0 R>>");
    object(
        &mut out,
        2,
        format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>").as_bytes(),
    );

    offsets.sort();
    let start = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).bytes());
    for (_, offset) in &offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n",
            offsets.len() + 1
        )
        .bytes(),
    );

    out
}

#[test]
fn one_page_reads_one_page() {
    let data = large(50);
    let (pdf, stats) = open(&data);
    let pdf = pdf.unwrap();
    assert_eq!(pdf.page_count(), 50);

    let page = pdf.page(30).unwrap();
    assert_eq!(page.render_dimensions().0, 31.0);
    assert_eq!(page.page_stream().unwrap(), vec![b'0'; IMAGE]);

    let read = stats.read.load(Ordering::Relaxed);
    assert!(read < 2 * IMAGE, "read {read} of {}", data.len());
}

#[test]
fn a_failed_read_does_not_read_the_rest() {
    let (pdf, stats) = open(&large(50));
    let pdf = pdf.unwrap();
    let before = stats.read.load(Ordering::Relaxed);
    stats.fail.store(true, Ordering::Relaxed);
    assert!(pdf.page(30).is_none());
    stats.fail.store(false, Ordering::Relaxed);
    assert!(pdf.page(30).is_some());
    assert!(stats.read.load(Ordering::Relaxed) - before < IMAGE);
}

fn pdfs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            pdfs(&path, out);
        } else if path.extension().is_some_and(|e| e == "pdf") {
            out.push(path);
        }
    }
}

/// Every object of every test PDF is the same from a stream as from memory.
#[test]
fn same_objects_as_from_memory() {
    let mut paths = vec![];
    pdfs(Path::new("../tests/pdfs"), &mut paths);
    paths.sort();
    assert!(!paths.is_empty());

    for path in paths {
        let data = std::fs::read(&path).unwrap();
        let memory = Pdf::new(data.clone()).ok();
        let (stream, _) = open(&data);
        let name = path.display();
        assert_eq!(memory.is_some(), stream.is_some(), "{name}");
        let (Some(memory), Some(stream)) = (memory, stream) else {
            continue;
        };

        assert_eq!(memory.version(), stream.version(), "{name}");
        let dump = |pdf: &Pdf| {
            let pages: Vec<_> = pdf
                .pages()
                .iter()
                .map(|p| {
                    (
                        p.render_dimensions(),
                        p.raw().data().to_vec(),
                        p.page_stream().map(<[u8]>::to_vec),
                    )
                })
                .collect();
            let objects: Vec<_> = pdf
                .objects()
                .into_iter()
                .map(|o| format!("{o:?}"))
                .collect();
            (pages, objects)
        };
        assert!(dump(&memory) == dump(&stream), "{name}");
    }
}

#[test]
fn an_empty_branch_has_no_pages() {
    let page = |id: u32, parent: u32, width: u32| {
        format!("{id} 0 obj\n<</Type/Page/Parent {parent} 0 R/MediaBox[0 0 {width} 9]>>\nendobj\n")
    };
    // No xref, so it is rebuilt.
    let data = [
        "%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n",
        "2 0 obj\n<</Type/Pages/Count 2/Kids[3 0 R 4 0 R]>>\nendobj\n",
        "3 0 obj\n<</Type/Pages/Count 0/Kids[]>>\nendobj\n",
        "4 0 obj\n<</Type/Pages/Count 2/Kids[5 0 R 6 0 R]>>\nendobj\n",
        &page(5, 4, 50),
        &page(6, 4, 60),
        "trailer\n<</Root 1 0 R>>\n",
    ]
    .concat();
    let pdf = open(data.as_bytes()).0.unwrap();
    let widths = [0, 1].map(|i| pdf.page(i).unwrap().render_dimensions().0);
    assert_eq!(widths, [50.0, 60.0]);
    assert!(pdf.page(2).is_none());
}

/// `page` finds what `pages` lists, when the page tree is sound.
#[test]
fn page_by_index() {
    let mut paths = vec![];
    pdfs(Path::new("../tests/pdfs"), &mut paths);

    for path in paths {
        let Ok(pdf) = Pdf::new(std::fs::read(&path).unwrap()) else {
            continue;
        };
        if pdf.page_count() != pdf.pages().len() {
            eprintln!(
                "{}: {} {}",
                path.display(),
                pdf.page_count(),
                pdf.pages().len()
            );
            continue;
        }
        for (i, page) in pdf.pages().iter().enumerate() {
            let found = pdf
                .page(i)
                .unwrap_or_else(|| panic!("{} {i}", path.display()));
            assert_eq!(
                found.raw().data(),
                page.raw().data(),
                "{} {i}",
                path.display()
            );
            assert_eq!(found.render_dimensions(), page.render_dimensions());
        }
        assert!(pdf.page(pdf.page_count()).is_none());
    }
}
