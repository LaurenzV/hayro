use alloc::borrow::Cow;
use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroU32;

use crate::error::{FormatError, HuffmanError, ParseError, Result, bail};
use crate::reader::Reader;

include!("huffman_tables_generated.rs");

#[derive(Debug)]
pub(crate) struct HuffmanTable(Cow<'static, [HuffmanNode]>);

impl HuffmanTable {
    pub(crate) fn build(lines: &[TableLine]) -> Result<Self> {
        let max_prefix_length = lines.iter().map(|l| l.prefix_length).max().unwrap_or(0);

        let mut nodes = vec![HuffmanNode::Intermediate([None; 2])];

        // Prefix lengths go up to 255, so codes are bit vectors; `None` once a code overflows its length.
        let mut current_code = Some(Vec::with_capacity(max_prefix_length as usize));

        for current_length in 1..=max_prefix_length {
            if let Some(code) = &mut current_code {
                code.push(false);
            }

            for line in lines {
                if line.prefix_length == current_length {
                    let code = current_code.as_mut().ok_or(HuffmanError::InvalidCode)?;
                    insert_code(&mut nodes, code, line)?;

                    match code.iter().rposition(|&bit| !bit) {
                        Some(i) => {
                            code[i] = true;
                            code[i + 1..].fill(false);
                        }
                        None => current_code = None,
                    }
                }
            }
        }

        Ok(Self(Cow::Owned(nodes)))
    }

    pub(crate) fn read_custom(reader: &mut Reader<'_>, strict: bool) -> Result<Self> {
        let flags = reader.read_byte().ok_or(ParseError::UnexpectedEof)?;

        if strict && flags & 0x80 != 0 {
            bail!(FormatError::ReservedBits);
        }

        let has_out_of_band = (flags & 1) != 0;
        let prefix_length_bits = ((flags >> 1) & 7) + 1;
        let range_length_bits = ((flags >> 4) & 7) + 1;

        let minimum_value = reader.read_i32().ok_or(ParseError::UnexpectedEof)?;

        let maximum_value = reader.read_i32().ok_or(ParseError::UnexpectedEof)?;

        let mut lines = Vec::new();
        let mut current_range_low = minimum_value;

        while current_range_low < maximum_value {
            let prefix_length = reader
                .read_bits(prefix_length_bits)
                .ok_or(HuffmanError::InvalidCode)? as u8;
            let range_length = reader
                .read_bits(range_length_bits)
                .ok_or(HuffmanError::InvalidCode)? as u8;

            lines.push(TableLine::new(
                current_range_low,
                prefix_length,
                range_length,
            ));

            let range_size = 1_i64
                .checked_shl(range_length as u32)
                .ok_or(HuffmanError::InvalidCode)?;
            let next_range_low = (current_range_low as i64)
                .checked_add(range_size)
                .ok_or(HuffmanError::InvalidCode)?;
            current_range_low =
                i32::try_from(next_range_low).map_err(|_| HuffmanError::InvalidCode)?;
        }

        lines.push(TableLine::lower(
            i64::from(minimum_value) - 1,
            reader
                .read_bits(prefix_length_bits)
                .ok_or(HuffmanError::InvalidCode)? as u8,
            32,
        ));

        lines.push(TableLine::new(
            maximum_value,
            reader
                .read_bits(prefix_length_bits)
                .ok_or(HuffmanError::InvalidCode)? as u8,
            32,
        ));

        if has_out_of_band {
            lines.push(TableLine::oob(
                reader
                    .read_bits(prefix_length_bits)
                    .ok_or(HuffmanError::InvalidCode)? as u8,
            ));
        }

        Self::build(&lines)
    }

    pub(crate) fn decode(&self, reader: &mut Reader<'_>) -> Result<Option<i32>> {
        let mut index = 0;

        loop {
            match self.0.get(index).ok_or(HuffmanError::InvalidCode)? {
                HuffmanNode::Intermediate(children) => {
                    let bit = reader.read_bit().ok_or(ParseError::UnexpectedEof)?;
                    let child = children[usize::from(bit != 0)].ok_or(HuffmanError::InvalidCode)?;
                    index = child.get() as usize;
                }
                HuffmanNode::Leaf(leaf) => {
                    if leaf.is_out_of_band {
                        return Ok(None);
                    }

                    let range_offset = i64::from(
                        reader
                            .read_bits(leaf.range_length)
                            .ok_or(HuffmanError::InvalidCode)?,
                    );

                    let value = if leaf.is_lower {
                        leaf.range_low - range_offset
                    } else {
                        leaf.range_low + range_offset
                    };

                    return Ok(Some(
                        i32::try_from(value).map_err(|_| HuffmanError::InvalidCode)?,
                    ));
                }
            }
        }
    }

    pub(crate) fn decode_no_oob(&self, reader: &mut Reader<'_>) -> Result<i32> {
        Ok(self.decode(reader)?.ok_or(HuffmanError::UnexpectedOob)?)
    }
}

pub(crate) struct TableSelection<'a> {
    flags: u16,
    custom_tables: core::slice::Iter<'a, &'a HuffmanTable>,
}

impl<'a> TableSelection<'a> {
    pub(crate) fn new(flags: u16, custom_tables: &'a [&'a HuffmanTable]) -> Self {
        Self {
            flags,
            custom_tables: custom_tables.iter(),
        }
    }

    pub(crate) fn select(
        &mut self,
        shift: u32,
        bits: u32,
        standard_tables: &[&'static HuffmanTable],
    ) -> Result<&'a HuffmanTable> {
        // The all-ones value of a field selects the next user-supplied table.
        let custom = (1 << bits) - 1;
        let value = (self.flags >> shift) & custom;

        if value == custom {
            Ok(*self
                .custom_tables
                .next()
                .ok_or(HuffmanError::MissingTables)?)
        } else {
            Ok(*standard_tables
                .get(usize::from(value))
                .ok_or(HuffmanError::InvalidSelection)?)
        }
    }
}

pub(crate) struct TableLine {
    pub(crate) range_low: i64,
    pub(crate) prefix_length: u8,
    pub(crate) range_length: u8,
    pub(crate) is_lower: bool,
    pub(crate) is_out_of_band: bool,
}

impl TableLine {
    pub(crate) const fn new(range_low: i32, prefix_length: u8, range_length: u8) -> Self {
        Self {
            range_low: range_low as i64,
            prefix_length,
            range_length,
            is_lower: false,
            is_out_of_band: false,
        }
    }

    const fn lower(range_high: i64, prefix_length: u8, range_length: u8) -> Self {
        Self {
            range_low: range_high,
            prefix_length,
            range_length,
            is_lower: true,
            is_out_of_band: false,
        }
    }

    const fn oob(prefix_length: u8) -> Self {
        Self {
            range_low: 0,
            prefix_length,
            range_length: 0,
            is_lower: false,
            is_out_of_band: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum HuffmanNode {
    Intermediate([Option<NonZeroU32>; 2]),
    Leaf(LeafData),
}

#[derive(Debug, Clone, Copy)]
struct LeafData {
    range_low: i64,
    range_length: u8,
    is_lower: bool,
    is_out_of_band: bool,
}

fn insert_code(nodes: &mut Vec<HuffmanNode>, code: &[bool], line: &TableLine) -> Result<()> {
    let mut index = 0;

    for &bit in code {
        let new_index = nodes.len();
        let HuffmanNode::Intermediate(children) = &mut nodes[index] else {
            bail!(HuffmanError::ConflictingCodes);
        };

        index = match children[usize::from(bit)] {
            Some(child) => child.get() as usize,
            None => {
                children[usize::from(bit)] = NonZeroU32::new(new_index as u32);
                nodes.push(HuffmanNode::Intermediate([None; 2]));
                new_index
            }
        };
    }

    nodes[index] = HuffmanNode::Leaf(LeafData {
        range_low: line.range_low,
        range_length: line.range_length,
        is_lower: line.is_lower,
        is_out_of_band: line.is_out_of_band,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HuffmanTable, TableLine};
    use crate::error::Result;
    use alloc::vec::Vec;

    fn build(prefix_lengths: &[u8]) -> Result<HuffmanTable> {
        let lines: Vec<_> = (0..)
            .zip(prefix_lengths)
            .map(|(value, length)| TableLine::new(value, *length, 0))
            .collect();

        HuffmanTable::build(&lines)
    }

    #[test]
    fn code_overflow() {
        let _ = build(&[1, 1, 1]);
        let _ = build(&[1, 1, 255]);
    }

    #[test]
    fn long_prefixes() {
        assert!(build(&[1, 255, 255]).is_ok());
    }
}
