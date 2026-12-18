use hayro_jbig2::{DecodeError, DecodeSettings, Globals};

use crate::{check_memory_limit_exceeded, check_with_memory_limit, read_stream};

const REGION_LIMIT: usize = (64 + 48) * 1024;

#[test]
fn immediate_regions() {
    check_with_memory_limit("memory_immediate_regions", "truchet", REGION_LIMIT);
}

#[test]
fn intermediate_regions() {
    check_memory_limit_exceeded("memory_intermediate_regions", REGION_LIMIT);
}

#[test]
fn page() {
    check_memory_limit_exceeded("memory_page", 49152);
}

#[test]
fn halftone_grid() {
    check_memory_limit_exceeded("memory_halftone_grid", REGION_LIMIT);
}

#[test]
fn symbol_dictionary_large_symbol() {
    check_memory_limit_exceeded("memory_symbol_dictionary_large_symbol", REGION_LIMIT);
}

#[test]
fn symbol_dictionary_many_symbols() {
    check_memory_limit_exceeded("memory_symbol_dictionary_many_symbols", 76 * 1024);
}

#[test]
fn symbol_dictionary_global() {
    check_memory_limit_exceeded("memory_symbol_dictionary_global", REGION_LIMIT);
}

#[test]
fn reexported_symbols() {
    let data = read_stream("symbol_huffman_refine_text_refine_export");
    let mut dictionaries = data[43..122].to_vec();
    let first = retained_bytes(&dictionaries);
    dictionaries.extend([
        0, 0, 0, 2, 0, 0x21, 1, 1, 0, 0, 0, 12, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0xc0,
    ]);
    assert_eq!(
        retained_bytes(&dictionaries) - first,
        3 * size_of::<usize>()
    );
}

#[test]
fn retained_custom_tables() {
    let data = read_stream("huffman_custom_tables");
    let first = retained_bytes(&data[43..65]);
    let three = retained_bytes(&data[43..108]);
    assert!(three > 2 * first);
}

#[test]
fn retained_symbol_contexts() {
    const FIRST_DICTIONARY: usize = 43;
    const SECOND_DICTIONARY: usize = 104;
    const THIRD_DICTIONARY: usize = 156;
    let data = read_stream("symbol_context_reuse");
    let settings = DecodeSettings {
        memory_limit: Some(128 * 1024),
        ..Default::default()
    };
    let globals = Globals::new(&data[FIRST_DICTIONARY..SECOND_DICTIONARY], &settings).unwrap();
    assert!(globals.retained_bytes() >= (1 << 16) + (1 << 13));
    assert_eq!(
        Globals::new(&data[FIRST_DICTIONARY..THIRD_DICTIONARY], &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
}

#[test]
fn retained_patterns_exclude_scratch_contexts() {
    let mmr = retained_bytes(&read_stream("halftone_single_pattern_mmr")[43..78]);
    let data = read_stream("halftone_single_pattern");
    let dictionary = &data[43..85];
    let retained = retained_bytes(dictionary);
    assert!(retained > 0);
    assert_eq!(mmr, retained);

    let limit = (1 << 16) + retained;
    let mut settings = DecodeSettings {
        memory_limit: Some(limit),
        ..Default::default()
    };
    Globals::new(dictionary, &settings).unwrap();
    settings.memory_limit = Some(limit - 1);
    assert_eq!(
        Globals::new(dictionary, &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
}

fn retained_bytes(data: &[u8]) -> usize {
    Globals::new(data, &DecodeSettings::default())
        .unwrap()
        .retained_bytes()
}
