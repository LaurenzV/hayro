use core::array::from_fn;

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    hash_256(INITIAL_256, data)
}

pub(crate) fn sha384(data: &[u8]) -> [u8; 48] {
    *hash_512(INITIAL_384, data).first_chunk().unwrap()
}

pub(crate) fn sha512(data: &[u8]) -> [u8; 64] {
    hash_512(INITIAL_512, data)
}

macro_rules! define_hash {
    (
        $hash:ident, $word:ty, $length:ty, $block_size:literal, $constants:ident,
        schedule: $schedule_0:expr, $schedule_1:expr,
        round: $round_a:expr, $round_e:expr,
    ) => {
        fn $hash(mut state: [$word; 8], data: &[u8]) -> [u8; $block_size / 2] {
            const LENGTH_START: usize = $block_size - size_of::<$length>();

            let (blocks, rest) = data.as_chunks::<$block_size>();

            for block in blocks {
                compress(&mut state, block);
            }

            let mut last = [0; $block_size];
            last[..rest.len()].copy_from_slice(rest);
            last[rest.len()] = 0x80;

            if rest.len() >= LENGTH_START {
                compress(&mut state, &last);
                last = [0; $block_size];
            }

            last[LENGTH_START..].copy_from_slice(&(data.len() as $length * 8).to_be_bytes());
            compress(&mut state, &last);

            fn compress(state: &mut [$word; 8], block: &[u8; $block_size]) {
                let schedule = |x: $word, [a, b, c]: [u32; 3]| {
                    x.rotate_right(a) ^ x.rotate_right(b) ^ (x >> c)
                };

                let round = |x: $word, [a, b, c]: [u32; 3]| {
                    x.rotate_right(a) ^ x.rotate_right(b) ^ x.rotate_right(c)
                };

                let block = block.as_chunks().0;
                let mut words: [$word; 16] = from_fn(|i| <$word>::from_be_bytes(block[i]));
                let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

                for (i, constant) in $constants.iter().enumerate() {
                    let word = |offset| words[(i + offset) % 16];
                    let mut current = word(0);

                    if i >= 16 {
                        current = current
                            .wrapping_add(schedule(word(1), $schedule_0))
                            .wrapping_add(word(9))
                            .wrapping_add(schedule(word(14), $schedule_1));
                        words[i % 16] = current;
                    }

                    let t1 = h
                        .wrapping_add(round(e, $round_e))
                        .wrapping_add((e & f) ^ (!e & g))
                        .wrapping_add(*constant)
                        .wrapping_add(current);

                    let t2 = round(a, $round_a).wrapping_add((a & b) ^ (a & c) ^ (b & c));

                    (h, g, f, e) = (g, f, e, d.wrapping_add(t1));
                    (d, c, b, a) = (c, b, a, t1.wrapping_add(t2));
                }

                for (state, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
                    *state = state.wrapping_add(value);
                }
            }

            let mut hash = [0; $block_size / 2];

            for (bytes, word) in hash.as_chunks_mut().0.iter_mut().zip(state) {
                *bytes = word.to_be_bytes();
            }

            hash
        }
    };
}

define_hash!(
    hash_256, u32, u64, 64, CONSTANTS_256,
    schedule: [7, 18, 3], [17, 19, 10],
    round: [2, 13, 22], [6, 11, 25],
);

define_hash!(
    hash_512, u64, u128, 128, CONSTANTS_512,
    schedule: [1, 8, 7], [19, 61, 6],
    round: [28, 34, 39], [14, 18, 41],
);

// The constants of SHA-256 are the high halves of those of SHA-512.
const INITIAL_256: [u32; 8] = high_halves(&INITIAL_512);
const CONSTANTS_256: [u32; 64] = high_halves(&CONSTANTS_512);

const INITIAL_384: [u64; 8] = [
    0xcbbb9d5dc1059ed8,
    0x629a292a367cd507,
    0x9159015a3070dd17,
    0x152fecd8f70e5939,
    0x67332667ffc00b31,
    0x8eb44a8768581511,
    0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];

const INITIAL_512: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const CONSTANTS_512: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

const fn high_halves<const N: usize, const M: usize>(words: &[u64; N]) -> [u32; M] {
    let mut halves = [0; M];
    let mut i = 0;

    while i < M {
        halves[i] = (words[i] >> 32) as u32;
        i += 1;
    }

    halves
}

#[cfg(test)]
mod tests {
    use super::{sha256, sha384, sha512};
    use sha2::{Digest, Sha256, Sha384, Sha512};

    #[test]
    fn all_lengths() {
        let data: [u8; 300] = core::array::from_fn(|i| (i * 167) as u8);

        for length in 0..data.len() {
            let data = &data[..length];

            assert_eq!(sha256(data), Sha256::digest(data).as_slice());
            assert_eq!(sha384(data), Sha384::digest(data).as_slice());
            assert_eq!(sha512(data), Sha512::digest(data).as_slice());
        }
    }
}
