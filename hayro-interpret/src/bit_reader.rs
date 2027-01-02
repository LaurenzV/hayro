pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    cur_pos: usize,
}

impl<'a> BitReader<'a> {
    #[inline]
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, cur_pos: 0 }
    }

    #[inline]
    pub(crate) fn align(&mut self) {
        self.cur_pos = self.cur_pos.next_multiple_of(8);
    }

    #[inline(always)]
    pub(crate) fn read(&mut self, bit_size: u8) -> Option<u32> {
        if !(1..=32).contains(&bit_size) {
            return None;
        }

        let bit_size = usize::from(bit_size);
        let byte_pos = self.cur_pos / 8;
        let bit_pos = self.cur_pos % 8;

        let value = if bit_size == 8 && bit_pos == 0 {
            u32::from(*self.data.get(byte_pos)?)
        } else {
            let num_bytes = (bit_pos + bit_size).div_ceil(8);
            let mut bytes = [0; 8];

            for (i, byte) in bytes.iter_mut().enumerate().take(num_bytes) {
                *byte = *self.data.get(byte_pos + i)?;
            }

            ((u64::from_be_bytes(bytes) << bit_pos) >> (64 - bit_size)) as u32
        };

        self.cur_pos += bit_size;

        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::BitReader;

    #[test]
    fn varying_sizes() {
        let mut reader = BitReader::new(&[0b10011000, 0b00011111, 0b10101001]);

        assert_eq!(reader.read(4), Some(0b1001));
        assert_eq!(reader.read(1), Some(0b1));
        assert_eq!(reader.read(8), Some(0b00000011));
        assert_eq!(reader.read(11), Some(0b11110101001));
        assert_eq!(reader.read(1), None);
    }

    #[test]
    fn unaligned_32_bits() {
        let mut reader = BitReader::new(&[0xF1, 0x23, 0x45, 0x67, 0x89]);

        assert_eq!(reader.read(4), Some(0xF));
        assert_eq!(reader.read(32), Some(0x12345678));
        assert_eq!(reader.read(4), Some(0x9));
    }

    #[test]
    fn align() {
        let mut reader = BitReader::new(&[0b10011000, 0x12, 0x34]);

        reader.align();
        assert_eq!(reader.read(4), Some(0b1001));
        reader.align();
        assert_eq!(reader.read(8), Some(0x12));
        reader.align();
        assert_eq!(reader.read(8), Some(0x34));
    }
}
