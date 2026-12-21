use crate::reader::is_whitespace;
use alloc::vec::Vec;

pub(crate) fn decode_into(data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    out.reserve(data.len().div_ceil(2));

    let mut digits = data.iter().copied().filter(|&b| !is_whitespace(b));

    while let Some(hi) = digits.next() {
        let lo = digits.next().map_or(Some(0), decode_hex_digit)?;
        out.push(decode_hex_digit(hi)? << 4 | lo);
    }

    Some(())
}

#[inline(always)]
fn decode_hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}
