use crate::reader::is_whitespace;
use alloc::vec::Vec;

pub(crate) fn decode_into(data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    out.reserve(data.len() / 5 * 4);

    let mut group = [0_u8; 5];
    let mut len = 0;

    for b in data.iter().copied().filter(|&b| !is_whitespace(b)) {
        match b {
            b'!'..=b'u' => {
                group[len] = b - b'!';
                len += 1;

                if len == 5 {
                    flush(&group, len, out)?;
                    len = 0;
                }
            }
            b'z' => {
                flush(&group, len, out)?;
                len = 0;
                out.extend_from_slice(&[0; 4]);
            }
            _ => return None,
        }
    }

    flush(&group, len, out)
}

fn flush(group: &[u8; 5], len: usize, out: &mut Vec<u8>) -> Option<()> {
    match len {
        0 => return Some(()),
        1 => return None,
        _ => {}
    }

    let mut value = 0_u32;

    for (i, &digit) in group.iter().enumerate() {
        let digit = if i < len { digit } else { b'u' - b'!' };
        value = value.checked_mul(85)?.checked_add(u32::from(digit))?;
    }

    out.extend_from_slice(&value.to_be_bytes()[..len - 1]);

    Some(())
}
