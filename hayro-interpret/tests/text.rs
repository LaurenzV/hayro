use crate::{record, text, trace};
use hayro_interpret::InterpreterSettings;
use hayro_test_support::{PdfBuilder, read_pdf};
use std::sync::Arc;

fn with_font(content: &str, font: &str) -> PdfBuilder {
    PdfBuilder::with_content(
        format!("BT /F1 10 Tf 10 50 Td {content} ET"),
        "/Font << /F1 5 0 R >>",
    )
    .object(5, format!("<< /Type /Font {font} >>"))
}

fn text_with_font(content: &str, font: &str) -> String {
    text(with_font(content, font).build())
}

#[test]
fn encoding_differences() {
    assert_eq!(
        text_with_font(
            "(ABCDE) Tj",
            "/Subtype /Type1 /BaseFont /Helvetica /Encoding << /Differences \
             [65 /ampersand /u00E9 /uni00660066 /f_f.liga /hyphen.case] >>"
        ),
        "&éffff-"
    );
}

#[test]
fn tex_glyph_names() {
    assert_eq!(
        text_with_font(
            "(BAC) Tj",
            "/Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Differences [65 /lscript /floorleft /floorright] >>"
        ),
        "⌊ℓ⌋"
    );
}

#[test]
fn zapf_dingbats() {
    assert_eq!(
        text_with_font("(4H%) Tj", "/Subtype /Type1 /BaseFont /ZapfDingbats"),
        "✔★☎"
    );
}

#[test]
fn type3_glyph_names() {
    let pdf = with_font(
        "(ABA) Tj",
        "/Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /Resources << >> \
         /CharProcs << /three 6 0 R /exclam 6 0 R >> /Encoding << /Differences [65 /three /exclam] >> \
         /FirstChar 65 /LastChar 66 /Widths [1 1]",
    )
    .stream(6, "", "1 0 d0");

    assert_eq!(text(pdf.build()), "3!3");
}

#[test]
fn to_unicode_with_cid_ranges() {
    let pdf = with_font(
        "<00030004> Tj",
        "/Subtype /Type0 /BaseFont /Tahoma /Encoding /Identity-H /ToUnicode 7 0 R \
         /DescendantFonts [6 0 R]",
    )
    .object(
        6,
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Tahoma /CIDSystemInfo \
         << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>",
    )
    .stream(
        7,
        "",
        "1 begincodespacerange <0000> <FFFF> endcodespacerange \
         1 begincidrange <0003> <0004> 72 endcidrange",
    );

    assert_eq!(text(pdf.build()), "HI");
}

#[test]
fn embedded_cid_fonts() {
    assert_eq!(text(read_pdf("embedded_cid_font")), "가나다あいう");
}

#[test]
fn symbolic_truetype_font() {
    assert_eq!(text(read_pdf("symbolic_truetype_font")), "αβγ");
}

#[test]
fn clip_mode() {
    assert_eq!(
        text_with_font("7 Tr (A) Tj", "/Subtype /Type1 /BaseFont /Courier"),
        "A"
    );
}

#[test]
fn standard_font_without_font_data() {
    let settings = InterpreterSettings {
        font_resolver: Arc::new(|_| None),
        ..InterpreterSettings::default()
    };

    let pdf = with_font("(Hi) Tj", "/Subtype /Type1 /BaseFont /Helvetica");

    assert_eq!(record(pdf.build(), settings).text, "Hi");
}

fn type3_font(program: u32, next_font: u32) -> String {
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] \
         /CharProcs << /a {program} 0 R >> /Encoding << /Differences [97 /a] >> \
         /FirstChar 97 /LastChar 97 /Widths [1] \
         /Resources << /Font << /F {next_font} 0 R >> >> >>"
    )
}

#[test]
fn type3_glyph_that_draws_itself() {
    let pdf = PdfBuilder::with_content("BT /F 1 Tf (a) Tj ET", "/Font << /F 5 0 R >>")
        .object(5, type3_font(6, 5))
        .stream(6, "", "1 0 d0 BT /F 1 Tf (aa) Tj ET");

    trace(pdf.build());
}

#[test]
fn deep_type3_font_chain() {
    let first = PdfBuilder::with_content("BT /F 1 Tf (a) Tj ET", "/Font << /F 5 0 R >>");
    let pdf = (5..500).fold(first, |pdf, number| {
        pdf.object(number, type3_font(number + 1_000, number + 1))
            .stream(number + 1_000, "", "1 0 d0 BT /F 1 Tf (a) Tj ET")
    });

    trace(pdf.build());
}
