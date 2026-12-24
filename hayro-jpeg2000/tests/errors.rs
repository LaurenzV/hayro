use crate::*;

#[test]
fn too_few_exponents() {
    check_error(
        "errors_too_few_exponents",
        DecodeSettings::default(),
        "not enough exponents provided in header",
    );
}

#[test]
fn palette_empty_cmap() {
    check_error(
        "errors_palette_empty_cmap",
        DecodeSettings::default(),
        "invalid JP2 box",
    );
}

#[test]
fn palette_column_too_deep() {
    check_error(
        "errors_palette_column_too_deep",
        DecodeSettings {
            strict: true,
            ..Default::default()
        },
        "invalid JP2 box",
    );
}

#[test]
fn reduced_below_tile_levels() {
    check_error(
        "codestream_tile_cod_fewer_levels",
        DecodeSettings {
            target_resolution: Some((32, 24)),
            ..Default::default()
        },
        "invalid component metadata",
    );
}

#[test]
fn jp2_invalid_codestream() {
    check_error(
        "errors_jp2_invalid_codestream",
        DecodeSettings::default(),
        "failed to parse COD marker",
    );
}

#[test]
fn too_many_bitplanes() {
    check_error(
        "errors_too_many_bitplanes",
        DecodeSettings::default(),
        "number of bitplanes is too large",
    );
}

#[test]
#[should_panic(expected = "buffer has the wrong size")]
fn store_u8_into_short_buffer() {
    let data = read_stream("code_blocks_all_styles");
    let image = Image::new(&data, &DecodeSettings::default()).unwrap();
    let mut ctx = DecoderContext::default();
    let decoded = image.decode(&mut ctx).unwrap();
    let mut buf = vec![0; decoded.components()[0].samples().len()];

    let _ = decoded.store_u8_into(&mut buf[1..]);
}
