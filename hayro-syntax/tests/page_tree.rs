use crate::load;
use hayro_syntax::object::Rect;
use hayro_syntax::page::Rotation;
use hayro_test_support::PdfBuilder;

#[test]
fn inherited_attributes() {
    let pdf = load(
        PdfBuilder::new()
            .object(
                2,
                "<< /Type /Pages /Kids [4 0 R 5 0 R] /Count 2 /MediaBox [0 0 200 100] /Rotate 90 \
                 /Resources << /Font << /F1 null >> >> >>",
            )
            .object(4, "<< /Type /Page >>")
            .object(
                5,
                "<< /Type /Page /CropBox [10 10 50 50] /Rotate 0 /Resources << >> >>",
            )
            .build(),
    );
    let [inheriting, overriding] = &pdf.pages()[..] else {
        panic!("expected two pages");
    };
    let coords = |rect: Rect| [rect.x0, rect.y0, rect.x1, rect.y1];
    let media_box = [0.0, 0.0, 200.0, 100.0];

    assert_eq!(coords(inheriting.media_box()), media_box);
    assert_eq!(coords(inheriting.crop_box()), media_box);
    assert!(matches!(inheriting.rotation(), Rotation::Horizontal));
    assert_eq!(inheriting.resources().fonts.len(), 1);

    assert_eq!(coords(overriding.media_box()), media_box);
    assert_eq!(coords(overriding.crop_box()), [10.0, 10.0, 50.0, 50.0]);
    assert!(matches!(overriding.rotation(), Rotation::None));
    assert!(overriding.resources().fonts.is_empty());
}

#[test]
fn content() {
    let pdf = load(
        PdfBuilder::new()
            .object(2, "<< /Type /Pages /Kids [4 0 R 5 0 R 6 0 R] /Count 3 >>")
            .object(4, "<< /Type /Page >>")
            .object(5, "<< /Type /Page /Contents 7 0 R >>")
            .object(6, "<< /Type /Page /Contents [7 0 R 8 0 R] >>")
            .stream(7, "", "q")
            .stream(8, "", "Q")
            .build(),
    );
    let contents = pdf
        .pages()
        .iter()
        .map(|page| page.content().into_owned())
        .collect::<Vec<_>>();

    assert_eq!(contents, [&b""[..], b"q", b"q Q "]);
}

#[test]
fn cycle() {
    let pdf = load(
        PdfBuilder::new()
            .object(2, "<< /Type /Pages /Kids [4 0 R 3 0 R] /Count 2 >>")
            .object(4, "<< /Type /Pages /Kids [2 0 R] /Count 1 >>")
            .build(),
    );

    pdf.pages();
}

#[test]
fn cycle_through_direct_nodes() {
    let pdf = load(
        PdfBuilder::new()
            .object(2, "<< /Type /Pages /Kids 4 0 R >>")
            .object(4, "[<< /Type /Page >> << /Type /Pages /Kids 5 0 R >>]")
            .object(
                5,
                "[<< /Type /Pages /Kids 4 0 R >> << /Type /Pages /Kids 5 0 R >> << /Type /Page >>]",
            )
            .build(),
    );

    pdf.pages();
}

#[test]
fn direct_nodes_with_shared_kids() {
    let last = 44;
    let builder = (4..last).fold(PdfBuilder::new(), |builder, number| {
        let node = format!("<< /Type /Pages /Kids {} 0 R >>", number + 1);

        builder.object(number, format!("[{node} {node}]"))
    });

    let pdf = load(
        builder
            .object(2, "<< /Type /Pages /Kids 4 0 R >>")
            .object(last, "[<< /Type /Page >>]")
            .build(),
    );

    pdf.pages();
}

#[test]
fn deeply_nested() {
    let last = 100_000;
    let builder = (4..last).fold(PdfBuilder::new(), |builder, number| {
        let kids = format!("<< /Type /Pages /Kids [{} 0 R] /Count 1 >>", number + 1);

        builder.object(number, kids)
    });

    let pdf = load(
        builder
            .object(2, "<< /Type /Pages /Kids [4 0 R] /Count 1 >>")
            .object(last, "<< /Type /Page >>")
            .build(),
    );

    pdf.pages();
}
