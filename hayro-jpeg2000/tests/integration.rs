use crate::*;

#[test]
fn gray_alpha() {
    check_output("jp2_gray_alpha", reference("main_ra"));
}

#[test]
fn scaled_12bit() {
    check_output("codestream_precision_12", reference("main_r_12bit"));
}

#[test]
fn scaled_mixed() {
    check_output("jp2_bpcc", reference("main_rgba_5_5_5_1bit"));
}

#[test]
fn cmyk() {
    check_output(
        "integration_cmyk",
        reference("integration_cmyk").tolerance(3),
    );
}

#[test]
fn cmyk_alpha() {
    check_output(
        "integration_cmyk_alpha",
        reference("integration_cmyk_alpha").tolerance(3),
    );
}

#[test]
fn icc_rgb() {
    check_output(
        "integration_icc_rgb",
        reference("integration_icc_rgb").tolerance(1),
    );
}

#[test]
fn icc_method_3_ignored() {
    check_output(
        "integration_icc_method_3_ignored",
        reference("integration_icc_method_3_ignored"),
    );
}

#[test]
fn cmyk_method_3_ignored() {
    check_output(
        "integration_cmyk_method_3_ignored",
        reference("integration_cmyk").tolerance(3),
    );
}

#[test]
fn colr_romm_rgb() {
    check_output(
        "integration_colr_romm_rgb",
        reference("integration_icc_rgb").tolerance(1),
    );
}

#[test]
fn icc_gray() {
    check_output("integration_icc_gray", reference("integration_icc_gray"));
}

#[test]
fn colr_cielab() {
    check_output(
        "integration_colr_cielab",
        reference("integration_colr_cielab").tolerance(3),
    );
}

#[test]
fn colr_cielab_alpha() {
    check_output(
        "integration_colr_cielab_alpha",
        reference("integration_colr_cielab_alpha").tolerance(3),
    );
}

#[test]
fn colr_cielab_16bit() {
    check_output(
        "integration_colr_cielab_16bit",
        reference("integration_colr_cielab_16bit").tolerance(3),
    );
}

#[test]
fn colr_cielab_signed() {
    check_output(
        "integration_colr_cielab_signed",
        reference("integration_colr_cielab").tolerance(3),
    );
}

#[test]
fn colr_cielab_31bit() {
    check_output(
        "integration_colr_cielab_31bit",
        reference("integration_colr_cielab_31bit").tolerance(3),
    );
}

#[test]
fn icc_invalid() {
    check_output("integration_icc_invalid", reference("main_rgb"));
}

#[test]
fn two_channels_without_alpha() {
    let _ = decode_output("integration_two_channels_without_alpha");
}

#[test]
fn palette_num_components() {
    let decoded = decode_output("integration_palette_num_components").unwrap();

    assert_eq!(
        (decoded.width, decoded.height, decoded.channels),
        (119, 101, 3)
    );
}
