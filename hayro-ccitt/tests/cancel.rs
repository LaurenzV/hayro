use hayro_ccitt::{CancelHandle, DecodeError, DecodeSettings, decode};

use crate::{Collector, G4, load_reference, read_stream};

#[test]
fn cancelled() {
    let data = read_stream("g4");
    let reference = load_reference("base");
    let settings = DecodeSettings {
        columns: reference[0].len() as u32,
        rows: Some(reference.len() as u32),
        end_of_block: false,
        end_of_line: false,
        rows_are_byte_aligned: false,
        encoding: G4,
        strict: false,
        cancel: Some(CancelHandle::new(|| true)),
    };
    let mut collector = Collector::new(settings.columns);

    assert_eq!(
        decode(&data, &mut collector, &settings),
        Err(DecodeError::Cancelled)
    );
}
