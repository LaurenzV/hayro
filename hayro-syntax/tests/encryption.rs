use crate::{id, load, load_error, rfind, value};
use hayro_syntax::object::{Dict, Stream, String as PdfString};
use hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro_test_support::{PdfBuilder, read_pdf};

const CONTENT: &str = "0.2 0.4 0.8 rg 10 10 80 80 re f";
const RC4_CONTENT: [u8; 31] = [
    0x52, 0x38, 0xa3, 0x3f, 0xb4, 0x3d, 0xdd, 0x34, 0x4a, 0x1c, 0x86, 0x06, 0xc9, 0x9f, 0x47, 0x9b,
    0xa8, 0xc2, 0xf0, 0xdc, 0x22, 0x7f, 0x3e, 0x01, 0xcd, 0x86, 0x22, 0xec, 0x2c, 0x24, 0x5c,
];

const RC4_FILTER: &str = "/V 4 /R 4 /Length 128 /CF << /StdCF << /CFM /V2 /Length 16 >> >>";
const UNSUPPORTED_TRAILER: &str =
    "trailer\n<< /Root 1 0 R /Encrypt << /Filter /Unknown /V 9 >> >>\n";
const PASSWORD_PROTECTED: LoadPdfError =
    LoadPdfError::Decryption(DecryptionError::PasswordProtected);

fn encrypted(entries: &str, content: impl AsRef<[u8]>) -> PdfBuilder {
    PdfBuilder::with_content(content, "")
        .object(
            5,
            format!(
                "<< /Filter /Standard /P -4 \
                 /O <566fa873ee33c797cd3b904fdadf814afa34df9a38f6ed41b984e2c6da2aa6f5> \
                 /U <2c1687a9517cff099bec62b8a7eddb7600000000000000000000000000000000> \
                 {entries} >>"
            ),
        )
        .trailer(
            "/Root 1 0 R /Encrypt 5 0 R \
             /ID [<0123456789abcdef0123456789abcdef> <0123456789abcdef0123456789abcdef>]",
        )
}

fn open(name: &str, password: &str) -> Pdf {
    Pdf::new_with_password(read_pdf(name), password).unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

fn content(pdf: &Pdf) -> String {
    String::from_utf8(pdf.pages()[0].page_stream().unwrap().to_vec()).unwrap()
}

fn string(pdf: &Pdf) -> Vec<u8> {
    let dict = pdf.xref().get::<Dict<'_>>(id(6)).unwrap();

    dict.get::<PdfString<'_>>(b"S").unwrap().to_vec()
}

fn with_wrong_offset_and_trailers(first: &str, last: &str) -> Vec<u8> {
    let mut data = PdfBuilder::new().object(4, "<< /V 4 >>").build();
    let offset = rfind(&data, b"\n4 1\n") + 5;
    data[offset..offset + 10].copy_from_slice(b"0000000002");

    let body = &data[..rfind(&data, b"startxref")];
    let (objects, table) = body.split_at(rfind(body, b"xref\n0 1\n"));
    let table_offset = objects.len() + first.len();

    [
        objects,
        first.as_bytes(),
        table,
        last.as_bytes(),
        format!("startxref\n{table_offset}\n%%EOF").as_bytes(),
    ]
    .concat()
}

#[test]
fn is_encrypted() {
    assert!(!load(PdfBuilder::new().build()).xref().is_encrypted());
    assert!(load(read_pdf("encrypted_aes_128")).xref().is_encrypted());
    assert!(open("password_aes_128", "user").xref().is_encrypted());
}

#[test]
fn empty_password() {
    for name in [
        "encrypted_rc4_rev2",
        "encrypted_rc4_rev3",
        "encrypted_aes_128",
        "encrypted_aes_256",
        "encrypted_aes_256_hardened",
    ] {
        assert!(
            content(&open(name, "")).contains("(Hello World!) Tj"),
            "{name}"
        );
    }
}

#[test]
fn user_and_owner_password() {
    for name in [
        "password_rc4_40",
        "password_rc4_128",
        "password_aes_128",
        "password_aes_256",
    ] {
        assert_eq!(load_error(read_pdf(name)), PASSWORD_PROTECTED, "{name}");

        for password in ["user", "owner"] {
            let pdf = open(name, password);
            assert_eq!(content(&pdf).trim_end(), CONTENT, "{name}, {password}");
        }
    }
}

#[test]
fn password_in_pdf_doc_encoding() {
    assert_eq!(content(&open("password_pdfdoc_encoding", "été€")), CONTENT);
}

#[test]
fn wrong_password_with_empty_user_password() {
    let data = encrypted("/V 2 /R 3 /Length 128", RC4_CONTENT).build();
    let pdf = Pdf::new_with_password(data, "wrong").unwrap();

    assert_eq!(content(&pdf), CONTENT);
}

#[test]
fn no_stream_filter() {
    let pdf = load(
        encrypted(&format!("{RC4_FILTER} /StrF /StdCF"), CONTENT)
            .object(6, "<< /S <53076b80> >>")
            .build(),
    );

    assert_eq!(content(&pdf), CONTENT);
    assert_eq!(string(&pdf), b"text");
}

#[test]
fn no_string_filter() {
    let pdf = load(
        encrypted(&format!("{RC4_FILTER} /StmF /StdCF"), RC4_CONTENT)
            .object(6, "<< /S (text) >>")
            .build(),
    );

    assert_eq!(content(&pdf), CONTENT);
    assert_eq!(string(&pdf), b"text");
}

#[test]
fn redefined_identity_filter() {
    let entries =
        "/V 4 /R 4 /Length 128 /CF << /Identity << /CFM /V2 /Length 16 >> >> /StmF /Identity";

    assert_eq!(content(&load(encrypted(entries, CONTENT).build())), CONTENT);
}

#[test]
fn unencrypted_metadata() {
    let pdf = open("encrypted_no_metadata_encryption", "");
    let metadata = pdf.xref().get::<Stream<'_>>(id(6)).unwrap();

    assert_eq!(content(&pdf), CONTENT);
    assert!(metadata.decoded().unwrap().starts_with(b"<?xpacket begin="));
}

#[test]
fn catalog_in_object_stream() {
    let pdf = open("encrypted_catalog_in_object_stream", "");
    let xref_stream = pdf.xref().get::<Stream<'_>>(id(13)).unwrap();

    assert!(content(&pdf).contains("(Catalog in ObjStm)"));
    assert_eq!(xref_stream.decoded().unwrap().len(), 98);
}

#[test]
fn too_long_key() {
    let _ = Pdf::new(encrypted("/V 4 /R 4 /Length 256", CONTENT).build());
}

#[test]
fn repair_with_catalog_in_object_stream() {
    let mut data = read_pdf("encrypted_catalog_in_object_stream");
    data.truncate(rfind(&data, b"startxref"));

    assert!(content(&load(data)).contains("(Catalog in ObjStm)"));
}

#[test]
fn repair_keeps_objects_in_encrypted_object_streams() {
    let mut data = read_pdf("encrypted_catalog_in_object_stream");
    data.extend(b"\n99 0 obj\n<< /V 99 >>\nendobj\n");
    let table_offset = data.len();
    let id = "<88bad8704b2349d48623acdb343d1f89>";
    data.extend(
        format!(
            "xref\n99 1\n0000000000 00000 n \ntrailer\n\
             << /Size 100 /Root 1 0 R /Encrypt 2 0 R /ID [{id}{id}] /Prev 3093 >>\n\
             {UNSUPPORTED_TRAILER}startxref\n{table_offset}\n%%EOF"
        )
        .into_bytes(),
    );

    let pdf = load(data);

    assert_eq!(value(&pdf, 99), Some(99));
    assert!(pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).is_some());
}

#[test]
fn repair_with_unsupported_trailer() {
    let first = with_wrong_offset_and_trailers(UNSUPPORTED_TRAILER, "");
    let last = with_wrong_offset_and_trailers("", UNSUPPORTED_TRAILER);
    let mut without_startxref = first.clone();
    without_startxref.truncate(rfind(&first, b"startxref"));

    for data in [first, last, without_startxref] {
        let pdf = load(data);

        assert_eq!(value(&pdf, 4), Some(4));
        assert_eq!(pdf.pages().len(), 1);
    }
}
