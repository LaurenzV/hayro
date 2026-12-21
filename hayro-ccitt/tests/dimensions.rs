use crate::{G3_1D, G3_2D, G4, check};
use hayro_ccitt::{DecodeSettings, RowSink, decode};

#[test]
fn width_1_g4() {
    check("width_1_g4", "width_1", |_| {});
}

#[test]
fn width_1_g3_1d() {
    check("width_1_g3_1d", "width_1", |s| s.encoding = G3_1D);
}

#[test]
fn width_1_g3_2d() {
    check("width_1_g3_2d", "width_1", |s| s.encoding = G3_2D);
}

#[test]
fn height_1_g4() {
    check("height_1_g4", "height_1", |_| {});
}

#[test]
fn height_1_g3_1d() {
    check("height_1_g3_1d", "height_1", |s| s.encoding = G3_1D);
}

#[test]
fn height_1_g3_2d() {
    check("height_1_g3_2d", "height_1", |s| s.encoding = G3_2D);
}

#[test]
fn max_columns_g4() {
    struct Discard;

    impl RowSink for Discard {
        fn push_row(&mut self, _: &[u32]) {}
    }

    let settings = DecodeSettings {
        columns: u32::MAX,
        rows: Some(1),
        end_of_block: false,
        end_of_line: false,
        rows_are_byte_aligned: false,
        encoding: G4,
        strict: false,
        cancel: None,
    };

    let _ = decode(&[0x80, 0x00], &mut Discard, &settings);
}
