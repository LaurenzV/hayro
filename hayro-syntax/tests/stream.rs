//! Reading PDFs from a byte stream.

use crate::rfind;
use hayro_syntax::object::{Array, Stream};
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

/// Fails the reads for which the function returns true, given their offset and length.
struct Failing<F>(Vec<u8>, F);

impl<F: Fn(usize, usize) -> bool + Send + Sync> ByteStream for Failing<F> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn read_at(&self, offset: usize, buf: &mut [u8]) -> bool {
        if self.1(offset, buf.len()) {
            return false;
        }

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
    assert_eq!(page.content(), vec![b'0'; IMAGE]);

    let read = stats.read.load(Ordering::Relaxed);
    assert!(read < 2 * IMAGE, "read {read} of {}", data.len());
}

#[test]
fn a_hybrid_file_is_not_read_whole() {
    let mut data = large(50);
    let prev = data.windows(6).rposition(|w| w == b"\nxref\n").unwrap() + 1;
    let stm = data.len();
    data.extend(
        b"999 0 obj\n<</Type/XRef/Size 999/W[1 1 0]/Index[998 1]/Length 2>>\n\
        stream\n\x01\x15\nendstream\nendobj\n",
    );
    let table = data.len();
    data.extend(
        format!(
            "xref\n0 0\ntrailer\n<</Size 999/Root 1 0 R/Prev {prev}/XRefStm {stm}>>\n\
             startxref\n{table}\n%%EOF\n"
        )
        .bytes(),
    );

    let (pdf, stats) = open(&data);
    assert_eq!(pdf.unwrap().page(30).unwrap().render_dimensions().0, 31.0);

    let read = stats.read.load(Ordering::Relaxed);
    assert!(read < 2 * IMAGE, "read {read} of {}", data.len());
}

#[test]
fn a_long_xref_stream_that_contains_an_end_is_not_cut() {
    let mut data = large(50);
    let prev = data.windows(6).rposition(|w| w == b"\nxref\n").unwrap() + 1;
    let stm = data.len();
    // Free entries, whose other fields can be anything.
    let entries = b"\0endstream".repeat(2000);
    data.extend(
        format!(
            "999 0 obj\n<</Type/XRef/Size 3000/W[1 1 8]/Index[1000 2000]/Length {}>>\nstream\n",
            entries.len()
        )
        .bytes(),
    );
    data.extend(entries);
    data.extend(b"\nendstream\nendobj\n");
    let table = data.len();
    data.extend(
        format!(
            "xref\n0 0\ntrailer\n<</Size 3000/Root 1 0 R/Prev {prev}/XRefStm {stm}>>\n\
             startxref\n{table}\n%%EOF\n"
        )
        .bytes(),
    );

    let (pdf, stats) = open(&data);
    assert_eq!(pdf.unwrap().page(30).unwrap().render_dimensions().0, 31.0);

    let read = stats.read.load(Ordering::Relaxed);
    assert!(read < 3 * IMAGE, "read {read} of {}", data.len());
}

#[cfg(feature = "std")]
#[test]
fn threads_share_what_they_read() {
    let data = large(20);
    let (pdf, stats) = open(&data);
    let pdf = pdf.unwrap();
    std::thread::scope(|scope| {
        for start in 0..8 {
            let pdf = &pdf;
            scope.spawn(move || {
                for i in (0..20).map(|i| (start + i) % 20) {
                    let page = pdf.page(i).unwrap();
                    assert_eq!(page.render_dimensions().0, (i + 1) as f32);
                    let content = vec![b'0' + (i % 10) as u8; IMAGE];
                    assert_eq!(page.content(), content);
                }
            });
        }
    });

    let before = stats.read.load(Ordering::Relaxed);
    assert!((0..20).all(|i| pdf.page(i).unwrap().content().len() == IMAGE));
    assert_eq!(stats.read.load(Ordering::Relaxed), before);
}

#[test]
fn passing_a_page_does_not_read_its_resources() {
    let pages = 10;
    let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned()];
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 3 + i)).collect();
    objects.push(format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>"));
    objects.extend((0..pages).map(|i| {
        format!(
            "<</Type/Page/MediaBox[0 0 9 9]/Resources {} 0 R>>",
            3 + pages + i
        )
    }));
    objects.extend((0..pages).map(|_| format!("<</X({})>>", "x".repeat(IMAGE))));
    let (pdf, stats) = open(&file(&objects, &[]));
    assert!(pdf.unwrap().page(9).is_some());
    assert!(stats.read.load(Ordering::Relaxed) < 3 * IMAGE);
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

/// A PDF with these objects, 1 up, and xref entries for further objects at places in them.
#[test]
fn a_failed_read_does_not_hide_the_encryption() {
    // The encryption dictionary is in the trailer of the first file, and an object in the second.
    for name in ["password_aes_128", "password_pdfdoc_encoding"] {
        let mut data = std::fs::read(format!("tests/pdfs/{name}.pdf")).unwrap();
        let end = data[rfind(&data, b"startxref")..].to_vec();
        data.extend(b"%\n".repeat(30_000));
        data.extend(end);

        for failing in 0..20 {
            let reads = AtomicUsize::new(0);
            let stream = Failing(data.clone(), move |_, _| {
                reads.fetch_add(1, Ordering::Relaxed) == failing
            });
            let pdf = Pdf::new(PdfData::from_stream(stream));
            assert!(pdf.is_err(), "{name} {failing}");
        }
    }
}

#[test]
fn a_failed_read_of_the_whole_file_keeps_the_xref() {
    let filler = "x".repeat(IMAGE);
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 2/Kids[3 0 R 4 0 R]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 50 9]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 60 9]/Cut 1>>".to_owned(),
        format!("({filler})"),
    ];
    let data = file(&objects, &["Cut 1"]);
    let len = data.len();
    let stream = Failing(data, move |_, read| read == len);
    let pdf = Pdf::new(PdfData::from_stream(stream)).unwrap();
    let objects = pdf.len();
    assert!(pdf.page(1).is_none());
    assert_eq!(pdf.len(), objects);
}

fn file(objects: &[String], entries: &[&str]) -> Vec<u8> {
    let mut out = "%PDF-1.4\n".to_owned();
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    offsets.extend(entries.iter().map(|e| out.find(e).unwrap()));
    let start = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for offset in &offsets {
        out += &format!("{offset:010} 00000 n \n");
    }
    out += &format!(
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n",
        offsets.len() + 1
    );

    out.into_bytes()
}

fn widths(pdf: &Pdf, pages: usize) -> Vec<Option<f32>> {
    (0..pages)
        .map(|i| pdf.page(i).map(|p| p.render_dimensions().0))
        .collect()
}

#[test]
fn an_updated_file_is_not_read_whole() {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 50 9]>>".to_owned(),
    ];
    objects.extend((0..1500).map(|_| "null".to_owned()));
    let mut data = file(&objects, &[]);
    let prev = data.windows(5).position(|w| w == b"xref\n").unwrap();

    let added = data.len();
    data.extend(format!("5000 0 obj\n({})\nendobj\n", "x".repeat(10 * IMAGE)).bytes());
    let start = data.len();
    data.extend(
        format!(
            "xref\n5000 1\n{added:010} 00000 n \ntrailer\n<</Size 5001/Root 1 0 R/Prev {prev}>>\nstartxref\n{start}\n%%EOF\n{}",
            " ".repeat(2000)
        )
        .bytes(),
    );

    let (pdf, stats) = open(&data);
    let pdf = pdf.unwrap();
    assert_eq!(pdf.len(), objects.len() + 1);
    assert_eq!(widths(&pdf, 1), [Some(50.0)]);
    let read = stats.read.load(Ordering::Relaxed);
    assert!(read < 3 * IMAGE, "read {read} of {}", data.len());
}

#[test]
fn pages_are_found_by_walking_the_tree() {
    let page = |width: u32| format!("<</Type/Page/MediaBox[0 0 {width} 9]>>");
    let catalog = "<</Type/Catalog/Pages 2 0 R>>".to_owned();
    let all = [50.0, 60.0, 70.0, 80.0].map(Some);

    for first in [
        "/Type/Pages/Count 2",
        "/Type/Pages/Count 1",
        "/Type/Pages/Count 3",
        "/Type/Pages",
        "/Count 2",
    ] {
        for count in ["/Count 4", "/Count 0", "", "/Count 9999999999"] {
            let pdf = open(&file(
                &[
                    catalog.clone(),
                    format!("<</Type/Pages{count}/Kids[3 0 R 4 0 R]>>"),
                    format!("<<{first}/Kids[5 0 R 6 0 R]>>"),
                    "<</Type/Pages/Count 2/Kids[7 0 R 8 0 R]>>".to_owned(),
                    page(50),
                    page(60),
                    page(70),
                    page(80),
                ],
                &[],
            ))
            .0
            .unwrap();
            assert_eq!(widths(&pdf, 4), all, "{first} {count}");
            assert!(pdf.page(4).is_none());
            assert_eq!(pdf.page_count(), 4, "{first} {count}");
        }
    }

    // Repeated pages count each time, and missing ones keep their number.
    for count in [0, 5] {
        let root =
            format!("<</Type/Pages/Count {count}/Kids[3 0 R 3 0 R 9 0 R 4 0 R 2 0 R 3 0 R]>>");
        let pdf = open(&file(&[catalog.clone(), root, page(50), page(60)], &[]))
            .0
            .unwrap();
        let expected = [Some(50.0), Some(50.0), None, Some(60.0), Some(50.0), None];
        assert_eq!(widths(&pdf, 6), expected);
        assert_eq!(pdf.page_count(), 5);
    }
}

#[test]
fn kids_that_are_also_nodes_hide_no_pages() {
    let page = |width: u32| format!("<</Type/Page/MediaBox[0 0 {width} 9]>>");
    let node = "<</Type/Pages/Kids[5 0 R 6 0 R]>>".to_owned();
    let array = "[5 0 R 6 0 R]".to_owned();
    let [a, b, c, d] = [40.0, 50.0, 60.0, 70.0].map(Some);

    for (kids, shared, expected) in [
        ("3 0 R 4 0 R 7 0 R", page(40), vec![a, d]),
        ("4 0 R 3 0 R 7 0 R", page(40), vec![a, d]),
        ("3 0 R 4 0 R 7 0 R", node.clone(), vec![b, c, d]),
        ("4 0 R 3 0 R 7 0 R", node, vec![b, c, d]),
        ("3 0 R 4 0 R 7 0 R", array.clone(), vec![b, c, None, d]),
        ("4 0 R 3 0 R 7 0 R", array, vec![None, b, c, d]),
    ] {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            format!("<</Type/Pages/Kids[{kids}]>>"),
            "<</Type/Pages/Kids 4 0 R>>".to_owned(),
            shared.clone(),
            page(50),
            page(60),
            page(70),
        ];
        let pdf = open(&file(&objects, &[])).0.unwrap();
        assert_eq!(widths(&pdf, expected.len()), expected, "{kids} {shared}");
        assert_eq!(pdf.page_count(), expected.len(), "{kids} {shared}");
        let listed = pdf.pages().iter().map(|page| page.render_dimensions().0);
        assert!(listed.eq(expected.into_iter().flatten()), "{kids} {shared}");
    }
}

#[test]
fn null_kids_are_no_kids() {
    for kids in ["null", "5 0 R"] {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R 4 0 R]>>".to_owned(),
            format!("<</Type/Page/MediaBox[0 0 50 9]/Kids {kids}>>"),
            "<</Type/Page/MediaBox[0 0 60 9]>>".to_owned(),
            "null".to_owned(),
        ];
        let pdf = open(&file(&objects, &[])).0.unwrap();
        assert_eq!(widths(&pdf, 3), [Some(50.0), Some(60.0), None], "{kids}");
        assert_eq!(pdf.pages().len(), 2, "{kids}");
    }
}

#[test]
fn page_replaced_by_a_repair() {
    let objects = "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R 4 0 R]>> endobj
3 0 obj <</Type/Page>> endobj
4 0 obj <</Type/Page>> endobj
3 0 obj 42 endobj
";
    let mut data = format!("{objects}xref\n1 4\n");
    for id in 1..4 {
        let offset = objects.find(&format!("{id} 0 obj")).unwrap();
        data += &format!("{offset:010} 00000 n \n");
    }
    // Object 4 has a wrong entry.
    data += &format!(
        "0000000000 00000 n \ntrailer <</Root 1 0 R>>\nstartxref\n{}\n%%EOF",
        objects.len()
    );

    assert_eq!(Pdf::new(data.into_bytes()).unwrap().pages().len(), 2);
}

#[test]
fn page_tree_replaced_by_a_repair() {
    let objects = "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R]>> endobj
3 0 obj <</Type/Page>> endobj
2 0 obj 42 endobj
";
    let mut data = format!("{objects}xref\n1 3\n");
    for id in 1..3 {
        let offset = objects.find(&format!("{id} 0 obj")).unwrap();
        data += &format!("{offset:010} 00000 n \n");
    }
    // Object 3 has a wrong entry.
    data += &format!(
        "0000000000 00000 n \ntrailer <</Root 1 0 R>>\nstartxref\n{}\n%%EOF",
        objects.len()
    );

    assert!(open(data.as_bytes()).0.is_some());
}

#[test]
fn shared_kids_found_by_a_repair() {
    let objects = "%PDF-1.7
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R 5 0 R 4 0 R]>> endobj
3 0 obj <</Type/Pages/Kids 6 0 R>> endobj
4 0 obj <</Type/Pages/Kids 6 0 R>> endobj
5 0 obj <</Type/Page>> endobj
6 0 obj [<</Type/Page>>] endobj
";
    let mut data = format!("{objects}xref\n1 5\n");
    for id in 1..5 {
        let offset = objects.find(&format!("{id} 0 obj")).unwrap();
        data += &format!("{offset:010} 00000 n \n");
    }
    // Object 5 has a wrong entry and object 6 has none.
    data += &format!(
        "0000000000 00000 n \ntrailer <</Root 1 0 R>>\nstartxref\n{}\n%%EOF",
        objects.len()
    );

    let pdf = Pdf::new(data.clone().into_bytes()).unwrap();
    assert_eq!(pdf.pages().len(), 2);
    assert!(open(data.as_bytes()).0.unwrap().page(1).is_some());
}

#[test]
fn a_node_with_the_kids_of_the_root_repeats_no_pages() {
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids 3 0 R>>".to_owned(),
        "[<</Type/Page/MediaBox[0 0 50 9]>> 4 0 R]".to_owned(),
        "<</Type/Pages/Kids 3 0 R>>".to_owned(),
    ];
    let pdf = open(&file(&objects, &[])).0.unwrap();
    assert_eq!(widths(&pdf, 2), [Some(50.0), None]);
    assert_eq!(pdf.pages().len(), 1);
}

#[test]
fn pages_of_inline_nodes_can_refer_to_their_ancestors() {
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids 3 0 R>>".to_owned(),
        "[<</Type/Pages/Kids 4 0 R>>]".to_owned(),
        "[<</Type/Page/Ancestor 3 0 R>>]".to_owned(),
    ];
    let pdf = open(&file(&objects, &[])).0.unwrap();
    let page = pdf.page(0).unwrap();
    assert!(page.raw().get::<Array<'_>>(b"Ancestor").is_some());
}

#[test]
fn passing_a_node_does_not_read_its_resources() {
    let count = 2000;
    let fonts: String = (0..20_000).map(|i| format!("/F{i} 1 0 R")).collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 4 0 R>>".to_owned(),
        format!("<</Font 1 0 R{fonts}>>"),
        "<</Type/Page/MediaBox[0 0 50 9]>>".to_owned(),
    ];
    objects.extend((1..count).map(|i| format!("<</Kids[{} 0 R]/Resources 2 0 R>>", 4 + i)));
    objects.push("<</Kids[3 0 R]/Resources 2 0 R>>".to_owned());
    let data = file(&objects, &[]);
    let start = std::time::Instant::now();
    let pdf = open(&data).0.unwrap();
    assert_eq!(widths(&pdf, 1), [Some(50.0)]);
    assert!(start.elapsed().as_millis() < 500);
}

#[test]
fn a_page_tree_takes_linear_time() {
    // Each node holds the next one twice, for 2^30 pages.
    let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned()];
    objects.extend((3..33).map(|i| format!("<</Type/Pages/Kids[{i} 0 R {i} 0 R]>>")));
    objects.push("<</Type/Page/MediaBox[0 0 50 9]>>".to_owned());
    let pdf = open(&file(&objects, &[])).0.unwrap();
    assert_eq!(pdf.page_count(), 1 << 30);
    assert_eq!(pdf.page((1 << 30) - 1).unwrap().render_dimensions().0, 50.0);
    assert!(pdf.page(1 << 30).is_none());

    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Kids[{}]>>", "3 0 R ".repeat(100_000)),
        format!(
            "<</Type/Page/MediaBox[0 0 50 9]/X[{}]>>",
            "0 ".repeat(100_000)
        ),
    ];
    let start = std::time::Instant::now();
    let pdf = open(&file(&objects, &[])).0.unwrap();
    assert_eq!(pdf.page(99_999).unwrap().render_dimensions().0, 50.0);
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn invalid_kids_are_read_once() {
    let count = 40_000;

    for (node, object) in [
        ("3 0 R ", "<</Type/Pages/Kids 42/Padding(PAD)>>"),
        ("<</Type/Page/Kids 3 0 R>>", "PAD 42"),
        ("<</Type/Pages/Kids 3 0 R>>", "PAD 42"),
    ] {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            format!("<</Type/Pages/Kids[{}4 0 R]>>", node.repeat(count)),
            object.replace("PAD", &" ".repeat(10 * count)),
            "<</Type/Page>>".to_owned(),
        ];
        let data = file(&objects, &[]);

        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let pdf = open(&data).0.unwrap();
            let _ = sender.send(pdf.page(0).is_some() && !pdf.pages().is_empty());
        });
        let found = receiver.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(found, Ok(true), "{node}");
    }
}

#[test]
fn inline_nodes_that_share_their_kids_take_linear_time() {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids 3 0 R>>".to_owned(),
    ];
    objects.extend(
        (4..34).map(|i| format!("[<</Type/Pages/Kids {i} 0 R>> <</Type/Pages/Kids {i} 0 R>>]")),
    );
    objects.push("[34 0 R]".to_owned());
    objects.push("<</Type/Page/MediaBox[0 0 50 9]>>".to_owned());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pdf = open(&file(&objects, &[])).0.unwrap();
        let last = pdf.page((1 << 30) - 1).map(|p| p.render_dimensions().0);
        let _ = sender.send((pdf.page_count(), last, pdf.pages().len()));
    });
    let found = receiver.recv_timeout(std::time::Duration::from_secs(10));
    assert_eq!(found, Ok((1 << 30, Some(50.0), 1)));
}

#[test]
fn indirect_nodes_that_share_their_kids_take_linear_time() {
    let count = 5000;
    let nodes: String = (4..4 + count).map(|id| format!("{id} 0 R ")).collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Kids[{nodes}]>>"),
        format!("[{}]", "<</Type/Page/MediaBox[0 0 50 9]>>".repeat(count)),
    ];
    objects.extend((0..count).map(|_| "<</Type/Pages/Kids 3 0 R>>".to_owned()));
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pdf = open(&file(&objects, &[])).0.unwrap();
        let _ = sender.send((
            pdf.page_count(),
            pdf.page(count * count - 1).is_some(),
            pdf.pages().len(),
        ));
    });
    let found = receiver.recv_timeout(std::time::Duration::from_secs(1));
    assert_eq!(found, Ok((count * count, true, count)));
}

#[test]
fn an_object_cut_by_another_entry_is_read_whole() {
    let content = "endstream 1 2 3";
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 50 9]/Rotate 4 0 R/Contents 5 0 R>>".to_owned(),
        "270".to_owned(),
        format!(
            "<</Length {}>>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];

    for entry in ["70\n", "0\nendobj\n5", "ream\nend", " 1 2 3", "3\nend"] {
        let data = file(&objects, &[entry]);
        let memory = Pdf::new(data.clone()).unwrap();
        let (pdf, stats) = open(&data);
        let pdf = pdf.unwrap();
        for pdf in [&memory, &pdf] {
            let page = pdf.page(0).unwrap();
            assert_eq!(page.render_dimensions(), (9.0, 50.0), "{entry}");
            let stream = page.content();
            assert_eq!(stream.trim_ascii_end(), content.as_bytes(), "{entry}");
        }
        let read = stats.read.load(Ordering::Relaxed);
        assert!(read <= 4 * data.len(), "{read}");
    }
}

#[test]
fn a_cut_stream_that_contains_an_end_is_read_whole() {
    let content = "1 2 3\nendstream\nendobj\n4 5 6 7 8 9";

    for length in [content.len().to_string(), "5 0 R".to_owned()] {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
            "<</Type/Page/Contents 4 0 R>>".to_owned(),
            format!("<</Length {length}>>\nstream\n{content}\nendstream"),
            content.len().to_string(),
        ];
        let (pdf, _) = open(&file(&objects, &["7 8 9"]));
        let pdf = pdf.unwrap();
        let stream = pdf.page(0).unwrap().content();
        assert_eq!(stream, content.as_bytes(), "{length}");
    }
}

#[test]
fn a_cut_stream_with_its_length_in_an_object_stream_is_read_whole() {
    let content = "1 2 3\nendstream\nendobj\n4 5 6 7 8 9";
    let member = format!("6 0 {}", content.len());
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
        "<</Type/Page/Contents 4 0 R>>".to_owned(),
        format!("<</Length 6 0 R>>\nstream\n{content}\nendstream"),
        format!(
            "<</Type/ObjStm/N 1/First 4/Length {}>>\nstream\n{member}\nendstream",
            member.len()
        ),
    ];

    let mut data = b"%PDF-1.5\n".to_vec();
    let mut entries = vec![];
    for (i, object) in objects.iter().enumerate() {
        entries.push([1, data.len() as u16, 0]);
        data.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    entries.push([2, 5, 0]);
    // A wrong entry that cuts the stream after the end in its data.
    let cut = data.windows(5).position(|w| w == b"7 8 9").unwrap();
    entries.push([1, cut as u16, 0]);

    let start = data.len();
    let length = 4 * entries.len();
    data.extend(
        format!("9 0 obj\n<</Type/XRef/Size 8/Root 1 0 R/W[1 2 1]/Index[1 7]/Length {length}>>\nstream\n")
            .bytes(),
    );
    for [kind, offset, index] in entries {
        data.push(kind as u8);
        data.extend(offset.to_be_bytes());
        data.push(index as u8);
    }
    data.extend(format!("\nendstream\nendobj\nstartxref\n{start}\n%%EOF\n").bytes());

    let (pdf, _) = open(&data);
    let pdf = pdf.unwrap();
    assert_eq!(pdf.page(0).unwrap().content(), content.as_bytes());
}

#[test]
fn cut_objects_share_one_copy_of_the_file() {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 50 9]>>".to_owned(),
    ];
    let filler = "x".repeat(200);
    objects
        .extend((0..500).map(|i| format!("<</Length 999>>\nstream\n{filler}cut{i:03}\nendstream")));
    let cuts: Vec<_> = (0..500).map(|i| format!("cut{i:03}")).collect();
    let cuts: Vec<_> = cuts.iter().map(String::as_str).collect();
    let data = file(&objects, &cuts);
    let (pdf, stats) = open(&data);
    assert!(pdf.unwrap().objects().into_iter().count() >= 500);
    let read = stats.read.load(Ordering::Relaxed);
    assert!(read <= 4 * data.len(), "{read} of {}", data.len());
}

#[test]
fn cut_object_streams_take_linear_time() {
    let count = 40_u8;
    let mut out = "%PDF-1.5\n".to_owned();
    let mut entries = vec![];
    let mut add = |id: u8, object: &str| {
        entries.push([&[id, 1][..], &(out.len() as u16).to_be_bytes(), &[0]].concat());
        out += &format!("{id} 0 obj\n{object}\n");
    };
    add(1, "<</Type/Catalog/Pages 2 0 R>>\nendobj");
    add(2, "<</Type/Pages/Count 1/Kids[3 0 R]>>\nendobj");
    add(3, "<</Type/Page/Contents 4 0 R>>\nendobj");
    add(4, "<</Length 110 0 R>>\nstream\nq Q\nendstream\nendobj");
    // The length of each is in the next one, none can be decoded and all lack their `endobj`.
    for i in 0..count {
        let (id, member, length) = (10 + i, 110 + i, 111 + i);
        add(
            id,
            &format!(
                "<</N 1/First 6/Length {length} 0 R/Filter/DCTDecode>>\nstream\n{member} 0 9\nendstream"
            ),
        );
    }
    entries.extend((0..count).map(|i| vec![110 + i, 2, 0, 10 + i, 0]));

    let start = out.len();
    entries.push([&[9, 1][..], &(start as u16).to_be_bytes(), &[0]].concat());
    let index: String = entries.iter().map(|e| format!("{} 1 ", e[0])).collect();
    let length = 4 * entries.len();
    out += &format!(
        "9 0 obj\n<</Type/XRef/Size 255/Root 1 0 R/W[1 2 1]/Index[{index}]/Length {length}>>\nstream\n"
    );
    let mut data = out.into_bytes();
    data.extend(entries.iter().flat_map(|e| &e[1..]));
    data.extend(format!("\nendstream\nendobj\nstartxref\n{start}\n%%EOF\n").bytes());

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pdf = open(&data).0.unwrap();
        let _ = sender.send(pdf.page(0).unwrap().content().into_owned());
    });
    let found = receiver.recv_timeout(std::time::Duration::from_secs(10));
    assert_eq!(found, Ok(b"q Q".to_vec()));
}

#[test]
fn a_chain_of_lengths_does_not_overflow_the_stack() {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Count 1/Kids[3 0 R]>>".to_owned(),
        "<</Type/Page/MediaBox[0 0 50 9]/Contents 4 0 R>>".to_owned(),
    ];
    objects.extend((5..20_005).map(|i| format!("<</Length {i} 0 R>>\nstream\n \nendstream")));
    let data = file(&objects, &[]);
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let pdf = open(&data).0.unwrap();
            let page = pdf.page(0).unwrap();
            assert!(page.raw().get::<Stream<'_>>(b"Contents").is_some());
        })
        .unwrap()
        .join()
        .unwrap();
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
                        p.content().into_owned(),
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
