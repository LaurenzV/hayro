use crate::{check, check_size, read_stream};
use hayro_jbig2::{DecodeError, DecodeOptions, DecodeSettings, File, FormatError};

#[test]
fn striped() {
    check("page_striped", "truchet");
}

#[test]
fn striped_unknown_height() {
    check("page_striped_unknown_height", "truchet");
}

#[test]
fn striped_last_stripe_implicit() {
    check("page_striped_last_stripe_implicit", "truchet");
}

#[test]
fn striped_single_stripe() {
    check("page_striped_single_stripe", "truchet");
}

#[test]
fn striped_no_end_of_stripe() {
    check("page_striped_no_end_of_stripe", "truchet");
}

#[test]
fn size_override_clips() {
    check_size("page_striped", "truchet", (81, 54));
}

#[test]
fn size_override_pads() {
    check_size("page_striped", "truchet", (179, 125));
}

#[test]
fn size_override_clips_and_pads() {
    check_size("page_striped", "truchet", (179, 54));
}

#[test]
fn size_override_empty() {
    let data = read_stream("page_striped");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let page = file.page(0).unwrap();

    assert_eq!(
        page.decode_with(&DecodeOptions::new().with_size(0, 109))
            .err(),
        Some(DecodeError::Format(FormatError::EmptyPage))
    );
}
