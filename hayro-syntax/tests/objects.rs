use crate::{id, load, rfind, value};
use hayro_syntax::object::{Array, Object};
use hayro_test_support::PdfBuilder;

#[test]
fn reference_to_itself() {
    let builder = PdfBuilder::new();
    let direct = builder.clone().object(4, "[4 0 R]");
    let compressed = builder.object_stream(5, &[(4, "[4 0 R]")]);

    for builder in [direct, compressed] {
        let pdf = load(builder.build());
        let array = pdf.xref().get::<Array<'_>>(id(4)).unwrap();

        array.iter::<Object<'_>>().count();
    }
}

#[test]
fn offset_before_object_header() {
    let mut data = PdfBuilder::new()
        .object(4, "<< /V 1 >>\nendobj\n4 0 obj\n<< /V 2 >>")
        .build();
    let entry = rfind(&data, b"\n4 1\n") + 5;
    let offset = data
        .windows(7)
        .position(|bytes| bytes == b"4 0 obj")
        .unwrap()
        - 1;
    data[entry..entry + 10].copy_from_slice(format!("{offset:010}").as_bytes());

    assert_eq!(value(&load(data), 4), Some(1));
}

#[test]
fn object_stream_with_many_objects() {
    let numbers = 4..50_004;
    let bodies: Vec<_> = numbers.clone().map(|n| format!("<< /V {n} >>")).collect();
    let objects: Vec<_> = numbers
        .clone()
        .zip(bodies.iter().map(String::as_str))
        .collect();

    let pdf = load(PdfBuilder::new().object_stream(50_004, &objects).build());

    assert!(numbers.clone().all(|n| value(&pdf, n) == Some(n)));
}

#[test]
fn object_stream_with_entry_in_itself() {
    let pdf = load(
        PdfBuilder::new()
            .object_stream(4, &[(5, "<< /V 5 >>"), (6, "2")])
            .stream(
                4,
                "/Type /ObjStm /N 6 0 R /First 9",
                "5 0 6 11 << /V 5 >> 2",
            )
            .build(),
    );

    value(&pdf, 5);
}

#[test]
fn nested_object_streams() {
    let last = 50_000;
    let builder = (4..last).rev().fold(PdfBuilder::new(), |builder, number| {
        builder.object_stream(number, &[(number + 1, "<< /V 1 >>")])
    });

    let pdf = load(builder.build());

    value(&pdf, last);
}
