use alloc::vec::Vec;
use core::array::from_fn;

pub(crate) fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: [u8; 256] = from_fn(|i| i as u8);
    let mut j = 0_u8;

    for (i, key) in (0..256).zip(key.iter().cycle()) {
        j = j.wrapping_add(state[i]).wrapping_add(*key);
        state.swap(i, usize::from(j));
    }

    let mut output = data.to_vec();
    let mut i = 0_u8;
    let mut j = 0_u8;

    for byte in &mut output {
        i = i.wrapping_add(1);
        let a = state[usize::from(i)];
        j = j.wrapping_add(a);
        let b = state[usize::from(j)];
        state[usize::from(i)] = b;
        state[usize::from(j)] = a;
        *byte ^= state[usize::from(a.wrapping_add(b))];
    }

    output
}

#[cfg(test)]
mod tests {
    use super::rc4;

    #[test]
    fn correctness() {
        assert_eq!(rc4(b"a", &[0x68]), b"x");
        assert_eq!(rc4(b"key", &[0x7F, 0x09, 0x47, 0x99]), b"test");
        assert_eq!(rc4(b"hello", &[0x78, 0x3E, 0xCD, 0x96, 0xCF]), b"world");
        assert_eq!(rc4(b"\x01\x02", &[0x0C, 0x74, 0xB9]), b"Hi!");
        assert_eq!(rc4(b"secret", &[0x80, 0x45, 0xB5]), b"msg");

        assert_eq!(
            rc4(
                b"encryption",
                &[
                    0x8A, 0x36, 0x3F, 0x85, 0xDB, 0x9A, 0x62, 0x7C, 0x6C, 0x56, 0x81, 0x89
                ]
            ),
            b"Hello World!"
        );
        assert_eq!(
            rc4(
                b"my_secret_key",
                &[
                    0x1D, 0xE2, 0xCE, 0x64, 0x4C, 0x88, 0x1C, 0x42, 0x7D, 0x94, 0x7B, 0x1C, 0x49,
                    0xCD, 0x62, 0x3F, 0xCA, 0x90, 0x99
                ]
            ),
            b"The quick brown fox"
        );
        assert_eq!(
            rc4(
                b"abcdefghijklmnop",
                &[
                    0xF8, 0xA8, 0x2A, 0xAE, 0x92, 0x2F, 0x8C, 0x3B, 0x13, 0xC7, 0x4B, 0x99, 0xDB,
                    0x41, 0x2C, 0x9F, 0x92, 0x59, 0xC2, 0xE5, 0x62, 0x2C
                ]
            ),
            b"This is a test message"
        );
        assert_eq!(
            rc4(
                b"password123",
                &[
                    0xDB, 0xC3, 0xA3, 0x21, 0x7E, 0x55, 0x0B, 0x65, 0xA2, 0x3F, 0x0E, 0xB7, 0x58,
                    0x7C, 0x28, 0xEE, 0xD6, 0x92, 0x05, 0xBC, 0x6C
                ]
            ),
            b"Decryption successful"
        );
        assert_eq!(
            rc4(
                b"very_long_key",
                &[
                    0xC6, 0xD2, 0x00, 0x3B, 0x8C, 0x18, 0x49, 0x2C, 0xD0, 0x5C, 0x8A, 0x34, 0xEC,
                    0xFE, 0xED, 0x62, 0xC0, 0x3C, 0x80, 0x81, 0x7E, 0x4E, 0xE1, 0x7D, 0xBD
                ]
            ),
            b"PDF uses RC4 for security"
        );
    }
}
