use crate::{load, rfind, value};
use hayro_test_support::PdfBuilder;
use std::sync::Barrier;

const THREADS: u32 = 8;

fn run_concurrently(f: impl Fn(u32) + Sync) {
    let barrier = Barrier::new(THREADS as usize);

    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let (f, barrier) = (&f, &barrier);

            scope.spawn(move || {
                barrier.wait();
                f(thread);
            });
        }
    });
}

#[test]
fn object_streams() {
    // Decoding has to take long enough for the other threads to request the same stream.
    let padding = " ".repeat(2_000_000);
    let bodies: Vec<_> = (6..30).map(|number| format!("<< /V {number} >>")).collect();
    let objects: Vec<_> = (6..).zip(bodies.iter().map(String::as_str)).collect();
    let (first, second) = objects.split_at(12);
    let data = PdfBuilder::new()
        .object_stream(4, &[first, &[(30, &padding)]].concat())
        .object_stream(5, &[second, &[(31, &padding)]].concat())
        .build();

    for _ in 0..32 {
        let pdf = load(data.clone());

        run_concurrently(|thread| {
            for offset in 0..24 {
                let number = 6 + (thread * 12 + offset) % 24;
                assert_eq!(value(&pdf, number), Some(number));
            }
        });
    }
}

#[test]
fn xref_repair() {
    let builder = (4..300).fold(PdfBuilder::new(), |builder, number| {
        builder.object(number, format!("<< /V {number} >>"))
    });

    let mut data = builder.build();
    let xref = rfind(&data, b"\n4 1\n");

    for entry in data[xref..]
        .chunks_mut("\n4 1\n0000000000 00000 n ".len())
        .take(6)
    {
        entry[5..15].copy_from_slice(b"0000000002");
    }

    for _ in 0..32 {
        let pdf = load(data.clone());

        run_concurrently(|thread| {
            for offset in 0..10 {
                let number = 4 + (thread + offset) % 10;
                assert_eq!(value(&pdf, number), Some(number));
            }
        });
    }
}
