use crate::*;

#[test]
fn colr_srgb() {
    check("jp2_colr_srgb", reference("main_rgb"));
}

#[test]
fn colr_greyscale() {
    check("jp2_colr_greyscale", reference("main_r"));
}

#[test]
fn colr_esrgb() {
    check("jp2_colr_esrgb", reference("main_rgb"));
}

#[test]
fn gray_alpha() {
    check("jp2_gray_alpha", reference("main_ra"));
}

#[test]
fn alpha_whole_image() {
    check("jp2_alpha_whole_image", reference("main_ra"));
}

#[test]
fn rgba() {
    check("jp2_rgba", reference("main_rgba"));
}

#[test]
fn cdef_alpha_not_last() {
    check("jp2_cdef_alpha_not_last", reference("main_rgba"));
}

#[test]
fn cdef_reordered() {
    check("jp2_cdef_reordered", reference("main_rgba"));
}

#[test]
fn bpcc() {
    check("jp2_bpcc", reference("main_rgba_5_5_5_1bit"));
}

#[test]
fn jpx_brand_rreq() {
    check("jp2_jpx_brand_rreq", reference("main_rgb"));
}

#[test]
fn extra_boxes() {
    check("jp2_extra_boxes", reference("main_rgb"));
}

#[test]
fn xl_box() {
    check("jp2_xl_box", reference("main_rgb"));
}

#[test]
fn jp2c_length_zero() {
    check("jp2_jp2c_length_zero", reference("main_rgb"));
}

#[test]
fn box_longer_than_file() {
    check("jp2_box_longer_than_file", reference("main_rgb"));
}

#[test]
fn trailing_box_longer_than_file() {
    check("jp2_trailing_box_longer_than_file", reference("main_rgb"));
}

#[test]
fn trailing_zero_box() {
    check("jp2_trailing_zero_box", reference("main_rgb"));
}

#[test]
fn duplicate_ihdr() {
    check("jp2_duplicate_ihdr", reference("main_rgb"));
}

#[test]
fn colr_sycc_444() {
    check("jp2_colr_sycc_444", reference("jp2_colr_sycc_444"));
}

#[test]
fn colr_sycc_422() {
    check("jp2_colr_sycc_422", reference("jp2_colr_sycc_422"));
}

#[test]
fn colr_sycc_420() {
    check("jp2_colr_sycc_420", reference("jp2_colr_sycc_420"));
}

#[test]
fn cdef_reversed_sycc() {
    check(
        "jp2_cdef_reversed_sycc",
        reference("jp2_cdef_reversed_sycc"),
    );
}

#[test]
fn colr_first_wins() {
    check("jp2_colr_first_wins", reference("jp2_cdef_reversed_sycc"));
}

#[test]
fn colr_ycck() {
    check("jp2_colr_ycck", reference("jp2_colr_ycck"));
}

#[test]
fn colr_sycc_signed_chroma() {
    check(
        "jp2_colr_sycc_signed_chroma",
        reference("jp2_colr_sycc_444"),
    );
}

#[test]
fn colr_ycck_signed_chroma() {
    check("jp2_colr_ycck_signed_chroma", reference("jp2_colr_ycck"));
}

#[test]
fn colr_sycc_mixed_precision() {
    check(
        "jp2_colr_sycc_mixed_precision",
        reference("jp2_colr_sycc_mixed_precision"),
    );
}

#[test]
fn unresolved_color_space_returns_raw_components() {
    let raw_settings = DecodeSettings {
        resolve_color_space: false,
        ..Default::default()
    };

    let sycc_data = read_stream("jp2_colr_sycc_444");
    let resolved_sycc = Image::new(&sycc_data, &DecodeSettings::default()).unwrap();
    let raw_sycc = Image::new(&sycc_data, &raw_settings).unwrap();
    assert!(matches!(
        raw_sycc.color_space(),
        hayro_jpeg2000::ColorSpace::RGB
    ));

    let mut resolved_ctx = DecoderContext::default();
    let mut raw_ctx = DecoderContext::default();
    let resolved_samples = resolved_sycc
        .decode(&mut resolved_ctx)
        .unwrap()
        .data_u8()
        .unwrap();
    let raw_samples = raw_sycc.decode(&mut raw_ctx).unwrap().data_u8().unwrap();
    assert_eq!(raw_samples.len(), resolved_samples.len());
    assert_ne!(raw_samples, resolved_samples);

    let cielab_data = read_stream("integration_colr_cielab");
    let resolved_lab = Image::new(&cielab_data, &DecodeSettings::default()).unwrap();
    let raw_lab = Image::new(&cielab_data, &raw_settings).unwrap();
    assert!(matches!(
        resolved_lab.color_space(),
        hayro_jpeg2000::ColorSpace::Icc { .. }
    ));
    assert!(matches!(
        raw_lab.color_space(),
        hayro_jpeg2000::ColorSpace::RGB
    ));
}
