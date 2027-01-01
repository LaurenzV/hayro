use crate::bit_reader::BitReader;
use crate::filter::predictor;
use crate::object::Dict;
use crate::object::dict::keys::EARLY_CHANGE;
use alloc::vec;
use alloc::vec::Vec;

pub(crate) fn decode(data: &[u8], params: &Dict<'_>) -> Option<Vec<u8>> {
    let early_change = params
        .get::<u8>(EARLY_CHANGE)
        .map(|e| e != 0)
        .unwrap_or(true);
    let decoded = decode_impl(data, early_change)?;

    predictor::apply(decoded, params)
}

const CLEAR_TABLE: usize = 256;
const EOD: usize = 257;
const MAX_ENTRIES: usize = 4096;
const INITIAL_SIZE: u16 = 258;

fn decode_impl(data: &[u8], early_change: bool) -> Option<Vec<u8>> {
    let mut table = Table::new(early_change);
    let mut bit_size = table.code_length();
    let mut reader = BitReader::new(data);
    let mut decoded = vec![];
    let mut prev = None;

    loop {
        let next = match reader.read(bit_size) {
            Some(code) => code as usize,
            None => {
                return Some(decoded);
            }
        };

        match next {
            CLEAR_TABLE => {
                table.clear();
                prev = None;
                bit_size = table.code_length();
            }
            EOD => return Some(decoded),
            new => {
                if new > table.size() {
                    return None;
                }

                if new < table.size() {
                    let entry = table.get(new)?;
                    let first_byte = entry[0];
                    decoded.extend_from_slice(entry);

                    if let Some(prev_code) = prev {
                        table.register(prev_code, first_byte);
                    }
                } else if new == table.size() && prev.is_some() {
                    let prev_code = prev.unwrap();
                    let prev_entry = table.get(prev_code)?;
                    let first_byte = prev_entry[0];

                    let new_entry = table.register(prev_code, first_byte)?;
                    decoded.extend_from_slice(new_entry);
                } else {
                    return None;
                }

                bit_size = table.code_length();
                prev = Some(new);
            }
        }
    }
}

struct Table {
    early_change: bool,
    entries: Vec<Option<Vec<u8>>>,
}

impl Table {
    fn new(early_change: bool) -> Self {
        let mut entries: Vec<_> = (0..=255).map(|b| Some(vec![b])).collect();

        entries.push(None);
        entries.push(None);

        Self {
            early_change,
            entries,
        }
    }

    fn push(&mut self, entry: Vec<u8>) -> Option<&[u8]> {
        if self.entries.len() >= MAX_ENTRIES {
            None
        } else {
            self.entries.push(Some(entry));
            self.entries.last()?.as_ref().map(|v| &**v)
        }
    }

    fn register(&mut self, prev: usize, new_byte: u8) -> Option<&[u8]> {
        let prev_entry = self.get(prev)?;

        let mut new_entry = Vec::with_capacity(prev_entry.len() + 1);
        new_entry.extend(prev_entry);
        new_entry.push(new_byte);
        self.push(new_entry)
    }

    fn get(&self, index: usize) -> Option<&[u8]> {
        self.entries.get(index)?.as_ref().map(|v| &**v)
    }

    fn clear(&mut self) {
        self.entries.truncate(INITIAL_SIZE as usize);
    }

    fn size(&self) -> usize {
        self.entries.len()
    }

    fn code_length(&self) -> u8 {
        const TEN: usize = 512;
        const ELEVEN: usize = 1024;
        const TWELVE: usize = 2048;

        let adjusted = self.entries.len() + (if self.early_change { 1 } else { 0 });

        if adjusted >= TWELVE {
            12
        } else if adjusted >= ELEVEN {
            11
        } else if adjusted >= TEN {
            10
        } else {
            9
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decode;
    use crate::object::Dict;

    #[test]
    fn decode_lzw() {
        let input = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        let decoded = decode(&input, &Dict::default()).unwrap();

        assert_eq!(decoded, vec![45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
    }
}
