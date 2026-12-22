use crate::load;
use hayro_test_support::PdfBuilder;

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
