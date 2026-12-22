use hayro_jbig2::{DecodeError, DecodeSettings, Globals};

use crate::{check_memory_limit_exceeded, check_with_memory_limit};

const REGION_LIMIT: usize = (256 + 48) * 1024;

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
    check_memory_limit_exceeded("memory_page", 48 * 1024);
}

#[test]
fn halftone_grid() {
    check_memory_limit_exceeded("memory_halftone_grid", REGION_LIMIT);

    let mut data = crate::read_stream("memory_halftone_grid");
    let flags = 93;
    data[flags] |= 8;
    data[flags + 1..flags + 5].copy_from_slice(&(1_u32 << 18).to_be_bytes());
    for height in [1_u32 << 16, 1 << 17, 1 << 19] {
        data[flags + 5..flags + 9].copy_from_slice(&height.to_be_bytes());
        let settings = DecodeSettings::new()
            .with_strict(true)
            .with_memory_limit(Some(REGION_LIMIT));
        let file = hayro_jbig2::File::new(&data, &settings).unwrap();
        let expected = if usize::BITS == 32 || height == 1 << 19 {
            DecodeError::Overflow(hayro_jbig2::OverflowError::BitmapDimension)
        } else {
            DecodeError::MemoryLimitExceeded
        };
        assert_eq!(file.page(0).unwrap().decode().err(), Some(expected));
    }
}

#[test]
fn symbol_dictionary_large_symbol() {
    check_memory_limit_exceeded("memory_symbol_dictionary_large_symbol", REGION_LIMIT);
}

#[test]
fn symbol_dictionary_many_symbols() {
    check_memory_limit_exceeded("memory_symbol_dictionary_many_symbols", 270 * 1024);
}

#[test]
fn symbol_dictionary_global() {
    check_memory_limit_exceeded("memory_symbol_dictionary_global", REGION_LIMIT);
}

#[test]
fn retained_symbol_contexts() {
    check_memory_limit_exceeded("symbol_context_reuse", 512 * 1024);
}

#[test]
fn retained_custom_tables() {
    let mut data = Vec::new();
    for number in 1..=128_u32 {
        data.extend(number.to_be_bytes());
        data.extend([53, 0, 0, 0, 0, 0, 10]);
        data.extend([0; 9]);
        data.push(0xc0);
    }
    Globals::new(&data, &DecodeSettings::new()).unwrap();
    let settings = DecodeSettings::new().with_memory_limit(Some(8 * 1024));
    assert_eq!(
        Globals::new(&data, &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
}

#[test]
fn collective_bitmaps_and_reexported_symbols() {
    let mut body = vec![0, 1, 0, 0, 0, 128, 0, 0, 0, 128];
    for height in 1..=128 {
        body.extend([0x5f, 0x80]);
        body.extend(std::iter::repeat_n(0, height));
    }
    body.extend([0x04, 0xe0]);
    let mut data = vec![0, 0, 0, 1, 0, 0, 0];
    data.extend((body.len() as u32).to_be_bytes());
    data.extend(body);
    let limit = if usize::BITS == 64 { 42 } else { 38 };
    let settings = DecodeSettings::new().with_memory_limit(Some(limit * 1024));
    assert_eq!(
        Globals::new(&data, &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
    let limit = if usize::BITS == 64 {
        43 * 1024
    } else {
        38 * 1024 + 512
    };
    let settings = DecodeSettings::new().with_memory_limit(Some(limit));
    Globals::new(&data, &settings).unwrap();

    let reexport = |data: &mut Vec<u8>, number| {
        data.extend([0, 0, 0, number, 0, 0x21, 1, 0, 0, 0, 0, 12]);
        data.extend([0, 1, 0, 0, 0, 128, 0, 0, 0, 0, 0x04, 0xe0]);
    };
    reexport(&mut data, 2);
    assert_eq!(
        Globals::new(&data, &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
    for number in 3..=128 {
        reexport(&mut data, number);
    }
    let settings = DecodeSettings::new().with_memory_limit(Some(256 * 1024));
    Globals::new(&data, &settings).unwrap();
    let settings = DecodeSettings::new().with_memory_limit(Some(80 * 1024));
    assert_eq!(
        Globals::new(&data, &settings).err(),
        Some(DecodeError::MemoryLimitExceeded)
    );
}
