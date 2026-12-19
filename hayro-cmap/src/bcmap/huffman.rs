use alloc::vec::Vec;

use super::reader::Reader;

#[derive(Debug)]
pub(super) struct HuffmanTable {
    counts: Vec<u16>,
    symbols: Vec<u32>,
}

impl HuffmanTable {
    pub(super) fn decode(&self, reader: &mut Reader<'_>) -> Option<u32> {
        let mut code = 0_u32;
        let mut first = 0_u32;
        let mut index = 0_usize;

        for &count in &self.counts {
            code |= u32::from(reader.read_bit()?);

            let count = u32::from(count);
            if let Some(offset) = code.checked_sub(first)
                && offset < count
            {
                return self.symbols.get(index + offset as usize).copied();
            }

            index += count as usize;
            first = first.checked_add(count)?.checked_mul(2)?;
            code = code.checked_mul(2)?;
        }

        None
    }
}

pub(super) fn decode_tables(data: &[u8]) -> Option<(HuffmanTable, HuffmanTable)> {
    let mut reader = Reader::new(data);
    let delta = decode_single_table(&mut reader, |r| r.read_u32())?;
    let count = decode_single_table(&mut reader, |r| r.read_u8().map(u32::from))?;

    Some((delta, count))
}

fn decode_single_table(
    reader: &mut Reader<'_>,
    read_sym: fn(&mut Reader<'_>) -> Option<u32>,
) -> Option<HuffmanTable> {
    let n_symbols = reader.read_u16()? as usize;
    let max_code_length = reader.read_u8()? as usize;

    if n_symbols == 0 {
        return Some(HuffmanTable {
            counts: Vec::new(),
            symbols: Vec::new(),
        });
    }

    let mut counts = Vec::with_capacity(max_code_length);
    for _ in 0..max_code_length {
        counts.push(reader.read_u16()?);
    }

    let mut symbols = Vec::with_capacity(n_symbols);
    for _ in 0..counts.iter().map(|&c| usize::from(c)).sum::<usize>() {
        symbols.push(read_sym(reader)?);
    }

    Some(HuffmanTable { counts, symbols })
}
