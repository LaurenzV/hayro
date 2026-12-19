use hayro_jbig2::{DecodeError, DecodeOptions, DecodeSettings, File};

use crate::{check_memory_limit_exceeded, check_with_memory_limit, read_stream};

#[test]
fn immediate_regions() {
    check_with_memory_limit("memory_immediate_regions", "truchet", 49152);
}

#[test]
fn intermediate_regions() {
    check_memory_limit_exceeded("memory_intermediate_regions", 49152);
}

#[test]
fn page() {
    check_memory_limit_exceeded("memory_page", 49152);
}

#[test]
fn halftone_grid() {
    check_memory_limit_exceeded("memory_halftone_grid", 49152);
}

#[test]
fn symbol_dictionary_large_symbol() {
    check_memory_limit_exceeded("memory_symbol_dictionary_large_symbol", 49152);
}

#[test]
fn symbol_dictionary_many_symbols() {
    check_memory_limit_exceeded("memory_symbol_dictionary_many_symbols", 8192);
}

#[test]
fn symbol_dictionary_global() {
    check_memory_limit_exceeded("memory_symbol_dictionary_global", 49152);
}

#[test]
fn progressive_keeps_error() {
    let data = read_stream("memory_intermediate_regions");
    let settings = DecodeSettings::new().with_memory_limit(Some(49152));
    let file = File::new(&data, &settings).unwrap();
    let mut decoder = file
        .page(0)
        .unwrap()
        .decode_progressive(&DecodeOptions::new())
        .unwrap();

    let error = loop {
        match decoder.step() {
            Ok(true) => {}
            Ok(false) => panic!("decoding succeeded"),
            Err(error) => break error,
        }
    };

    assert_eq!(error, DecodeError::MemoryLimitExceeded);
    assert_eq!(decoder.step(), Err(error));
    assert_eq!(decoder.finish().err(), Some(error));
}
