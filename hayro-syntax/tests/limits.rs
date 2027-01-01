use crate::id;
use hayro_syntax::content::TypedIter;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::object::Stream;
use hayro_syntax::object::stream::DecodeFailure;
use hayro_syntax::{DecodeLimits, LoadOptions, LoadPdfError, Pdf};
use hayro_test_support::PdfBuilder;
use miniz_oxide::deflate::compress_to_vec_zlib;

const LIMIT: usize = 1 << 20;

const STREAM_LIMIT: DecodeLimits = DecodeLimits {
    max_stream_len: Some(LIMIT),
    max_total_len: None,
};

#[test]
fn flate_bomb() {
    let bomb = zeros(16 * LIMIT);

    assert_eq!(
        decode("/Filter /FlateDecode", &bomb, DecodeLimits::default()),
        Ok(16 * LIMIT)
    );
    assert_eq!(decode("/Filter /FlateDecode", &bomb, STREAM_LIMIT), Err(()));
}

#[test]
fn nested_flate_bomb() {
    let bomb = compress_to_vec_zlib(&zeros(64 * LIMIT), 9);
    let entries = "/Filter [/FlateDecode /FlateDecode]";

    assert_eq!(decode(entries, &bomb, STREAM_LIMIT), Err(()));
}

#[test]
fn ascii85_flate_bomb() {
    let bomb = ascii85(&zeros(16 * LIMIT));

    assert_eq!(decode("/Filter [/A85 /Fl]", &bomb, STREAM_LIMIT), Err(()));
}

#[test]
fn lzw_bomb() {
    let bomb = lzw_runs(4);

    assert_eq!(
        decode("/Filter /LZWDecode", &bomb, DecodeLimits::default()),
        Ok(29_483_520)
    );
    assert_eq!(decode("/Filter /LZWDecode", &bomb, STREAM_LIMIT), Err(()));
}

#[test]
fn run_length_bomb() {
    let bomb = [129, 0].repeat(16 * LIMIT / 128);

    assert_eq!(
        decode("/Filter /RunLengthDecode", &bomb, STREAM_LIMIT),
        Err(())
    );
}

#[test]
fn total_limit() {
    let limits = DecodeLimits {
        max_stream_len: None,
        max_total_len: Some(LIMIT),
    };
    let data = PdfBuilder::new()
        .stream(4, "/Filter /FlateDecode", zeros(LIMIT / 2))
        .stream(5, "/Filter /FlateDecode", zeros(LIMIT / 2 + 1))
        .build();
    let pdf = load_with_limits(data, limits).unwrap();
    let stream = |number| pdf.xref().get::<Stream<'_>>(id(number)).unwrap();

    assert!(stream(4).decoded().is_ok());
    assert!(matches!(
        stream(5).decoded(),
        Err(DecodeFailure::LimitExceeded)
    ));
}

#[test]
fn object_stream_bomb() {
    let pages = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    let objects = format!("2 0 {pages}{}", " ".repeat(16 * LIMIT));
    let entries = "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode";
    let data = PdfBuilder::new()
        .object_stream(4, &[(2, pages)])
        .stream(4, entries, compress_to_vec_zlib(objects.as_bytes(), 6))
        .build();

    assert!(load_with_limits(data.clone(), DecodeLimits::default()).is_ok());
    assert_eq!(
        load_with_limits(data, STREAM_LIMIT).err(),
        Some(LoadPdfError::LimitExceeded)
    );
}

#[test]
fn inline_image_bomb() {
    let content = inline_image("/W 4096 /H 4096", &zeros(16 * LIMIT));

    assert_eq!(
        decode_inline_image(&content, DecodeLimits::default()),
        Ok(16 * LIMIT)
    );
    assert_eq!(decode_inline_image(&content, STREAM_LIMIT), Err(()));
}

#[test]
fn inline_image_larger_than_its_size() {
    let content = inline_image("/W 16 /H 16", &zeros(16 * LIMIT));

    assert_eq!(
        decode_inline_image(&content, DecodeLimits::default()),
        Err(())
    );
}

fn load_with_limits(data: Vec<u8>, decode_limits: DecodeLimits) -> Result<Pdf, LoadPdfError> {
    let options = LoadOptions {
        decode_limits,
        ..LoadOptions::default()
    };

    Pdf::new_with_options(data, options)
}

fn decode(entries: &str, data: &[u8], limits: DecodeLimits) -> Result<usize, ()> {
    let pdf = load_with_limits(PdfBuilder::new().stream(4, entries, data).build(), limits).unwrap();
    let stream = pdf.xref().get::<Stream<'_>>(id(4)).unwrap();

    match stream.decoded() {
        Ok(decoded) => Ok(decoded.len()),
        Err(DecodeFailure::LimitExceeded) => Err(()),
        Err(error) => panic!("{error:?}"),
    }
}

fn decode_inline_image(content: &[u8], limits: DecodeLimits) -> Result<usize, ()> {
    let pdf = load_with_limits(PdfBuilder::with_content(content, "").build(), limits).unwrap();
    let content = pdf.pages()[0].content();
    let mut ops = TypedIter::with_xref(&content, pdf.xref());

    while let Some(op) = ops.next() {
        if let TypedInstruction::InlineImage(image) = op {
            return match image.0.decoded() {
                Ok(decoded) => Ok(decoded.len()),
                Err(DecodeFailure::LimitExceeded) => Err(()),
                Err(error) => panic!("{error:?}"),
            };
        }
    }

    panic!("no inline image");
}

fn inline_image(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut content = format!("BI {entries} /BPC 8 /CS /G /F [/AHx /Fl] ID ").into_bytes();

    for byte in data {
        content.extend(format!("{byte:02X}").as_bytes());
    }

    content.extend(b"> EI");
    content
}

fn zeros(len: usize) -> Vec<u8> {
    compress_to_vec_zlib(&vec![0; len], 6)
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();

    for chunk in data.chunks(4) {
        let mut group = [0; 4];
        group[..chunk.len()].copy_from_slice(chunk);
        let mut value = u32::from_be_bytes(group);
        let mut digits = [0; 5];

        for digit in digits.iter_mut().rev() {
            *digit = b'!' + (value % 85) as u8;
            value /= 85;
        }

        encoded.extend(&digits[..chunk.len() + 1]);
    }

    encoded.extend(b"~>");
    encoded
}

// Each run of codes fills the table with ever longer strings of `a`.
fn lzw_runs(runs: usize) -> Vec<u8> {
    let code_length = |size: u32| match size + 1 {
        2048.. => 12,
        1024.. => 11,
        512.. => 10,
        _ => 9,
    };
    let mut codes = Vec::new();

    for _ in 0..runs {
        codes.push((u32::from(b'a'), code_length(258)));
        codes.extend((258..4096).map(|code| (code, code_length(code))));
        codes.push((256, code_length(4096)));
    }

    let mut encoded = Vec::new();
    let (mut bits, mut len) = (0_u64, 0);

    for (code, length) in codes {
        bits = bits << length | u64::from(code);
        len += length;

        while len >= 8 {
            len -= 8;
            encoded.push((bits >> len) as u8);
        }
    }

    encoded.push((bits << (8 - len)) as u8);
    encoded
}
