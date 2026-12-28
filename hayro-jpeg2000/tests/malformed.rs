use crate::*;

fn check_malformed(stream: &str) {
    let _ = decode(stream, &DecodeSettings::default());
}

#[test]
fn coding_pass_count_overflow() {
    check_malformed("malformed_coding_pass_count_overflow");
}

#[test]
fn max_resolution_reached() {
    check_malformed("malformed_max_resolution_reached");
}
