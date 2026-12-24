use alloc::vec::Vec;
use core::array::from_fn;

type Block = [u8; 16];
type State = [u32; 4];

pub(crate) fn encrypt_cbc_128(key: &[u8; 16], iv: &Block, data: &mut [u8]) {
    let round_keys = expand_key::<11>(key);
    let mut previous = to_state(iv);

    for block in data.as_chunks_mut().0 {
        let input = xor(to_state(block), previous);
        previous = apply_rounds::<1, 11>(&ENCRYPTION, &round_keys, input);
        *block = to_block(previous);
    }
}

pub(crate) fn decrypt_cbc_128(key: &[u8; 16], iv: &Block, data: &[u8]) -> Vec<u8> {
    decrypt_cbc::<11>(key, iv, data)
}

pub(crate) fn decrypt_cbc_256(key: &[u8; 32], iv: &Block, data: &[u8]) -> Vec<u8> {
    decrypt_cbc::<15>(key, iv, data)
}

fn decrypt_cbc<const KEYS: usize>(key: &[u8], iv: &Block, data: &[u8]) -> Vec<u8> {
    let round_keys = decryption_keys::<KEYS>(key);
    let blocks = data.as_chunks().0;
    let mut output = Vec::with_capacity(blocks.as_flattened().len());
    let mut previous = to_state(iv);

    for block in blocks {
        let input = to_state(block);
        let decrypted = apply_rounds::<3, KEYS>(&DECRYPTION, &round_keys, input);
        output.extend(to_block(xor(decrypted, previous)));
        previous = input;
    }

    output
}

// `SHIFT` is how far the second row is shifted: 1 for encryption, 3 for decryption.
#[inline(always)]
fn apply_rounds<const SHIFT: usize, const KEYS: usize>(
    tables: &Tables,
    round_keys: &[State; KEYS],
    block: State,
) -> State {
    let shift_rows = |state: State| -> State {
        from_fn(|i| {
            state[i] & 0xff
                | state[(i + SHIFT) % 4] & 0xff00
                | state[(i + 2) % 4] & 0xff_0000
                | state[(i + 3 * SHIFT) % 4] & 0xff00_0000
        })
    };

    let mut state = xor(block, round_keys[0]);

    for round_key in &round_keys[1..KEYS - 1] {
        state = xor(shift_rows(state).map(|word| tables.mix(word)), *round_key);
    }

    let substituted = shift_rows(state).map(|word| tables.substitute(word));

    xor(substituted, round_keys[KEYS - 1])
}

fn expand_key<const KEYS: usize>(key: &[u8]) -> [State; KEYS] {
    let key = key.as_chunks().0;
    let mut round_keys = [[0; 4]; KEYS];
    let words = round_keys.as_flattened_mut();

    for (word, bytes) in words.iter_mut().zip(key) {
        *word = u32::from_le_bytes(*bytes);
    }

    let mut round_constant = 1;

    for i in key.len()..words.len() {
        let mut word = words[i - 1];

        if i % key.len() == 0 {
            word = ENCRYPTION.substitute(word.rotate_right(8));
            word ^= u32::from(round_constant);
            round_constant = gf_multiply(round_constant, 2);
        } else if key.len() == 8 && i % 8 == 4 {
            word = ENCRYPTION.substitute(word);
        }

        words[i] = words[i - key.len()] ^ word;
    }

    round_keys
}

fn decryption_keys<const KEYS: usize>(key: &[u8]) -> [State; KEYS] {
    let mut round_keys = expand_key(key);
    round_keys.reverse();

    // The tables also undo the substitution, which must not happen for the keys.
    for word in round_keys[1..KEYS - 1].as_flattened_mut() {
        *word = DECRYPTION.mix(ENCRYPTION.substitute(*word));
    }

    round_keys
}

static ENCRYPTION: Tables = Tables::new(S_BOX, [2, 1, 1, 3]);
static DECRYPTION: Tables = Tables::new(invert(&S_BOX), [14, 9, 13, 11]);

const S_BOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

struct Tables {
    s_box: [u8; 256],
    // Combines the substitution with the multiplication by the mixing matrix, for each row.
    mixed: [[u32; 256]; 4],
}

impl Tables {
    const fn new(s_box: [u8; 256], coefficients: [u8; 4]) -> Self {
        let mut mixed = [[0; 256]; 4];
        let mut i = 0;

        while i < 256 {
            let mut column = [0; 4];
            let mut row = 0;

            while row < 4 {
                column[row] = gf_multiply(s_box[i], coefficients[row]);
                row += 1;
            }

            let column = u32::from_le_bytes(column);
            mixed[0][i] = column;
            mixed[1][i] = column.rotate_left(8);
            mixed[2][i] = column.rotate_left(16);
            mixed[3][i] = column.rotate_left(24);
            i += 1;
        }

        Self { s_box, mixed }
    }

    #[inline(always)]
    fn substitute(&self, word: u32) -> u32 {
        u32::from_le_bytes(word.to_le_bytes().map(|byte| self.s_box[usize::from(byte)]))
    }

    #[inline(always)]
    fn mix(&self, word: u32) -> u32 {
        let [a, b, c, d] = word.to_le_bytes().map(usize::from);

        (self.mixed[0][a] ^ self.mixed[1][b]) ^ (self.mixed[2][c] ^ self.mixed[3][d])
    }
}

const fn invert(s_box: &[u8; 256]) -> [u8; 256] {
    let mut inverse = [0; 256];
    let mut i = 0;

    while i < 256 {
        inverse[s_box[i] as usize] = i as u8;
        i += 1;
    }

    inverse
}

const fn gf_multiply(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;

    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }

        let overflow = a & 0x80 != 0;
        a <<= 1;

        if overflow {
            a ^= 0x1b;
        }

        b >>= 1;
    }

    product
}

#[inline(always)]
fn to_state(block: &Block) -> State {
    let words = block.as_chunks().0;

    from_fn(|i| u32::from_le_bytes(words[i]))
}

#[inline(always)]
fn to_block(state: State) -> Block {
    let bytes = state.map(u32::to_le_bytes);

    from_fn(|i| bytes[i / 4][i % 4])
}

#[inline(always)]
fn xor(a: State, b: State) -> State {
    from_fn(|i| a[i] ^ b[i])
}

#[cfg(test)]
mod tests {
    use super::{decrypt_cbc_128, decrypt_cbc_256, encrypt_cbc_128};
    use aes::{Aes128, Aes256};
    use cbc::Encryptor;
    use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::NoPadding};

    const LENGTHS: [usize; 6] = [0, 16, 32, 48, 160, 4096];

    fn bytes<const N: usize>(seed: usize) -> [u8; N] {
        core::array::from_fn(|i| ((i + seed) * 167 + (i >> 8)) as u8)
    }

    #[test]
    fn aes_128() {
        for (seed, length) in LENGTHS.into_iter().enumerate() {
            let (key, iv) = (bytes(seed), bytes(seed + 100));
            let plaintext = &bytes::<4096>(seed + 200)[..length];
            let mut expected = plaintext.to_vec();
            Encryptor::<Aes128>::new(&key.into(), &iv.into())
                .encrypt_padded::<NoPadding>(&mut expected, length)
                .unwrap();

            let mut encrypted = plaintext.to_vec();
            encrypt_cbc_128(&key, &iv, &mut encrypted);

            assert_eq!(encrypted, expected);
            assert_eq!(decrypt_cbc_128(&key, &iv, &encrypted), plaintext);
        }
    }

    #[test]
    fn aes_256() {
        for (seed, length) in LENGTHS.into_iter().enumerate() {
            let (key, iv) = (bytes(seed), bytes(seed + 100));
            let plaintext = &bytes::<4096>(seed + 200)[..length];
            let mut encrypted = plaintext.to_vec();
            Encryptor::<Aes256>::new(&key.into(), &iv.into())
                .encrypt_padded::<NoPadding>(&mut encrypted, length)
                .unwrap();

            assert_eq!(decrypt_cbc_256(&key, &iv, &encrypted), plaintext);
        }
    }
}
