use core::array::from_fn;

pub(crate) fn md5(data: &[u8]) -> [u8; 16] {
    let mut state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let (blocks, rest) = data.as_chunks();

    for block in blocks {
        compress(&mut state, block);
    }

    let mut last = [0; 64];
    last[..rest.len()].copy_from_slice(rest);
    last[rest.len()] = 0x80;

    if rest.len() >= 56 {
        compress(&mut state, &last);
        last = [0; 64];
    }

    last[56..].copy_from_slice(&(data.len() as u64 * 8).to_le_bytes());
    compress(&mut state, &last);

    let mut hash = [0; 16];

    for (bytes, word) in hash.as_chunks_mut().0.iter_mut().zip(state) {
        *bytes = word.to_le_bytes();
    }

    hash
}

fn compress(state: &mut [u32; 4], block: &[u8; 64]) {
    let block = block.as_chunks().0;
    let words = from_fn(|i| u32::from_le_bytes(block[i]));
    let mut current = *state;

    rounds::<0>(&mut current, &words, |i| i, |b, c, d| (b & c) | (!b & d));

    rounds::<1>(
        &mut current,
        &words,
        |i| 5 * i + 1,
        |b, c, d| (d & b) | (!d & c),
    );

    rounds::<2>(&mut current, &words, |i| 3 * i + 5, |b, c, d| b ^ c ^ d);
    rounds::<3>(&mut current, &words, |i| 7 * i, |b, c, d| c ^ (b | !d));

    for (state, value) in state.iter_mut().zip(current) {
        *state = state.wrapping_add(value);
    }
}

#[inline(always)]
fn rounds<const PASS: usize>(
    state: &mut [u32; 4],
    words: &[u32; 16],
    word_index: impl Fn(usize) -> usize,
    mix: impl Fn(u32, u32, u32) -> u32,
) {
    let [mut a, mut b, mut c, mut d] = *state;

    for i in 0..16 {
        let sum = a
            .wrapping_add(mix(b, c, d))
            .wrapping_add(CONSTANTS[PASS * 16 + i])
            .wrapping_add(words[word_index(i) % 16]);

        let rotated = sum.rotate_left(SHIFTS[PASS][i % 4]);

        (a, d, c, b) = (d, c, b, b.wrapping_add(rotated));
    }

    *state = [a, b, c, d];
}

const SHIFTS: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

const CONSTANTS: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

#[cfg(test)]
mod tests {
    use super::md5;

    #[test]
    fn all_lengths() {
        let data: [u8; 150] = core::array::from_fn(|i| (i * 167) as u8);

        for length in 0..data.len() {
            let data = &data[..length];

            assert_eq!(md5(data), ::md5::compute(data).0);
        }
    }
}
